# 一次性归因工具：直接解码 .pax v4/v5 帧，判定 SF=100 数据集是否含 null
# 用法: python tools/verify_forbp.py <dir> <table>  （默认 benches/tpch_data/100 lineitem）
# 布局: header(32B) + 字段名表 + [crc32 u32 | payload]*
#       payload = row_count u32 | keys i64*n | deleted u8*n | col_frame*
#       col_frame = data_count u32 | enc_tag u32 | frame_len u32 | body
#       body(v5) = phys u8 | width u8 | validity region | data region | zone_map
#       region = is_comp u8 | raw_len u32 | comp_len u32 | payload (zstd if is_comp)
#       data region = base(width B) | bit_width u8 | packed
#       zone_map = flag u8 | min cv | max cv | null_count u64 | distinct u64
import sys, struct, zlib

def u32(b, o): return struct.unpack_from('<I', b, o)[0]
def u64(b, o): return struct.unpack_from('<Q', b, o)[0]
def i64(b, o): return struct.unpack_from('<q', b, o)[0]

def parse_header(b):
    assert b[:4] == b'PAX1', b[:4]
    version, n_blocks, n_cols, block_size = struct.unpack_from('<IIII', b, 4)
    pos = 32
    names = []
    for _ in range(n_cols):
        ln = u32(b, pos); pos += 4
        names.append(b[pos:pos+ln].decode()); pos += ln
    return version, n_blocks, names, pos

def read_region(b, pos):
    is_comp = b[pos]
    raw_len, comp_len = u32(b, pos+1), u32(b, pos+5)
    pos += 9
    payload = b[pos:pos+comp_len]
    if is_comp == 1:
        import zstandard
        payload = zstandard.ZstdDecompressor().decompress(payload, max_output_size=raw_len)
    assert len(payload) == raw_len, f"region len {len(payload)} != {raw_len}"
    return payload, pos + comp_len

def read_cv(b, pos):
    tag = b[pos]
    if tag == 0: return None, pos+1
    if tag == 1: return i64(b, pos+1), pos+9
    if tag == 2: return struct.unpack_from('<d', b, pos+1)[0], pos+9
    if tag == 3:
        ln = u32(b, pos+1); return b[pos+5:pos+5+ln].decode(errors='replace'), pos+5+ln
    if tag == 4: return struct.unpack_from('<B', b, pos+1)[0], pos+2
    if tag == 5: return struct.unpack_from('<qi', b, pos+1)[0], pos+17
    return f'tag{tag}', pos+1

def decode_col(b, pos):
    """返回 (名字推断跳过, 下列偏移, enc_tag, 解码值列表或 None, null 位图, zone_map)"""
    start = pos
    data_count = u32(b, pos); pos += 4
    enc_tag = u32(b, pos); pos += 4
    if enc_tag == 6:  # v4 fixed
        frame_len = u32(b, pos); pos += 4
        body_end = pos + frame_len
        phys, width = b[pos], b[pos+1]; pos += 2
        validity, pos = read_region(b, pos)
        raw, pos = read_region(b, pos)
        vals = None
        nulls = [bool((validity[i//8] >> (i%8)) & 1) for i in range(data_count)]
        if width == 8:
            vals = [i64(raw, i*8) for i in range(data_count)]
        return body_end, enc_tag, vals, nulls, None
    if enc_tag == 7:  # v4 var
        frame_len = u32(b, pos); pos += 4
        body_end = pos + frame_len
        pos += 2
        validity, pos = read_region(b, pos)
        nulls = [bool((validity[i//8] >> (i%8)) & 1) for i in range(data_count)]
        return body_end, enc_tag, None, nulls, None
    if enc_tag == 8:  # v5 FORBP
        frame_len = u32(b, pos); pos += 4
        body_end = pos + frame_len
        phys, width = b[pos], b[pos+1]; pos += 2
        validity, pos = read_region(b, pos)
        data_region, pos = read_region(b, pos)
        base = int.from_bytes(data_region[:width], 'little')
        bw = data_region[width]
        packed = data_region[width+1:]
        expect = (bw * data_count + 7) // 8
        assert len(packed) == expect, f"packed {len(packed)} != {expect}"
        wmask = (1 << (width*8)) - 1 if width*8 < 128 else (1<<128)-1
        vals = []
        if bw == 0:
            vals = [base & wmask] * data_count
        else:
            mask = (1 << bw) - 1
            for i in range(data_count):
                bit = i * bw; byte = bit // 8; sh = bit % 8
                window = int.from_bytes(packed[byte:byte+8].ljust(8, b'\0'), 'little')
                vals.append((base + (window >> sh & mask)) & wmask)
        nulls = [bool((validity[i//8] >> (i%8)) & 1) for i in range(data_count)]
        # zone_map（帧尾）
        zm_flag = b[pos]; pos += 1
        zm = None
        if zm_flag:
            mn, pos = read_cv(b, pos); mx, pos = read_cv(b, pos)
            nc, dc = u64(b, pos), u64(b, pos+8); pos += 16
            zm = (mn, mx, nc, dc)
        assert pos == body_end, f"frame boundary {pos} != {body_end}"
        return body_end, enc_tag, vals, nulls, zm
    if enc_tag in (4, 5):  # LZ4 / Zstd 压缩列（老格式）
        import zstandard
        raw_size = u32(b, pos); comp_size = u32(b, pos+4); pos += 8
        body = b[pos:pos+comp_size]; pos += comp_size
        if enc_tag == 5:
            body = zstandard.ZstdDecompressor().decompress(body, max_output_size=raw_size)
        else:
            import lz4.frame  # 未装则跳过
            body = lz4.frame.decompress(body)
        assert len(body) == raw_size, f"raw {len(body)} != {raw_size}"
        # body = CV 值流 × data_count + null bitmap × data_count + zone_map
        p = 0
        vals = []
        for _ in range(data_count):
            tag = body[p]
            if tag == 0: vals.append(None); p += 1
            elif tag == 1: vals.append(i64(body, p+1)); p += 9
            elif tag == 2: vals.append(struct.unpack_from('<d', body, p+1)[0]); p += 9
            elif tag == 3:
                ln = u32(body, p+1); vals.append(body[p+5:p+5+ln].decode(errors='replace')); p += 5+ln
            elif tag == 4: vals.append(body[p+1] != 0); p += 2
            elif tag == 5: vals.append(struct.unpack_from('<qi', body, p+1)[0]); p += 17
            else: vals.append(f'tag{tag}'); p += 1
        nulls = [body[p+i] != 0 for i in range(data_count)]
        return pos, enc_tag, vals, nulls, None
    # 其他（压缩列）——无 frame_len，跳不动，直接报停
    return None, enc_tag, None, None, None

def main():
    d = sys.argv[1] if len(sys.argv) > 1 else 'benches/tpch_data/100'
    table = sys.argv[2] if len(sys.argv) > 2 else 'lineitem'
    b = open(f'{d}/{table}.pax', 'rb').read()
    version, n_blocks, names, pos = parse_header(b)
    print(f"version={version} blocks={n_blocks} cols={names} data_start=0x{pos:X}")
    # idx 文件：逐块 offset/row_count/key_min/key_max（28B/块）——用它跳块
    idx = open(f'{d}/{table}.pax.idx','rb').read()
    assert idx[:4] == b'PXI1'
    idx_n = u32(idx, 8)
    entries = [struct.unpack_from('<QIqq', idx, 12+28*i) for i in range(idx_n)]
    # 抽样块：首块、中间 3 块、最后一块（.pax 本体 offset 含 crc，故 +4）
    picks = [0, idx_n//3, idx_n//2, 2*idx_n//3, idx_n-1]
    for bi in picks:
        off, rc, kmin, kmax = entries[bi]
        pos = off + 4  # crc32
        row_count = u32(b, pos); pos += 4
        assert row_count == rc, f"block{bi} rows {row_count} != idx {rc}"
        pos += 8 * row_count + row_count
        issues = []
        for ci, name in enumerate(names):
            end, enc, vals, nulls, zm = decode_col(b, pos)
            if end is None:
                issues.append(f"{name}: enc={enc} 非v4/v5")
                break
            n_null = sum(nulls)
            # 键/业务列非空断言（系统列全 null 是预期）
            if name not in ('_pks_uid','_pks_owner') and n_null:
                issues.append(f"{name}: {n_null} nulls!")
            # zm 与值流一致性（V5 定宽列）
            if zm and vals and zm[0] is not None and isinstance(zm[0], int):
                if min(vals) != zm[0] or max(vals) != zm[2+0] if False else False: pass
                if (min(vals), max(vals)) != (zm[0], zm[1]):
                    issues.append(f"{name}: vals[{min(vals)}..{max(vals)}] != zm[{zm[0]}..{zm[1]}]")
            pos = end
        stat = 'CLEAN' if not issues else '; '.join(issues)
        print(f"block[{bi}] rows={rc} keys=[{kmin}..{kmax}] {stat}")
    print("OK")

main()
