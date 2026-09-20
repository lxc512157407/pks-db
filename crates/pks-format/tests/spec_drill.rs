//! §7.9 从零解析器演练——锚点测试（spec 字节级示例可执行化）
//!
//! 每个锚点至少一个字节级示例；测试侧 mini 编码器与解码器独立实现（交叉验证）。
//! 本文件同时是 plan46 spec 的可执行契约：spec 变 → 测试失败 → 代码跟改。

use pks_format::constants::*;
use pks_format::error::PaxError;
use pks_format::idx::IdxFile;
use pks_format::pax::*;
use pks_format::{BitReader, Crc32};

// ============================================================================
// 测试侧 mini 写入器（从零，独立于解码器）
// ============================================================================

/// LSB-first 位流写入器（测试专用）
struct BitWriter {
    out: Vec<u8>,
    bit_pos: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self { out: vec![], bit_pos: 0 }
    }

    /// 写 n 位，值的低位先进流（LSB-first，与 BitReader 对称）
    fn write_bits(&mut self, value: u64, n: u8) {
        for i in 0..n {
            let bit = ((value >> i) & 1) as u8;
            if self.bit_pos == 0 {
                self.out.push(0);
            }
            let last = self.out.last_mut().unwrap();
            *last |= bit << self.bit_pos;
            self.bit_pos += 1;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_pos != 0 {
            self.out.push(0); // 补齐最后字节
        }
        self.out
    }
}


/// 回填 frame_len（头偏移 5-9）——统一处理避免借用冲突
fn set_len(f: &mut Vec<u8>) {
    let total = f.len() as u32;
    f[5..9].copy_from_slice(&total.to_le_bytes());
}

fn u32le(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn u16le(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}

/// 列帧公共头（11B）
fn frame_header(enc: u8, data_count: u32, frame_len: u32, phys: u8, flags: u8) -> Vec<u8> {
    let mut v = vec![enc];
    v.extend_from_slice(&u32le(data_count));
    v.extend_from_slice(&u32le(frame_len));
    v.push(phys);
    v.push(flags);
    v
}

/// zone_map 1B（has_stats=0）
fn zone_empty() -> Vec<u8> {
    vec![0]
}

/// 构造 v4-fixed I64 列帧
fn fixed_i64_frame(values: &[i64], nulls: Option<&[bool]>) -> Vec<u8> {
    let flags = if nulls.is_some() { FLAG_HAS_VALIDITY } else { 0 };
    let vlen = if nulls.is_some() { (values.len() + 7) / 8 } else { 0 };
    let frame_len = 11 + 1 + vlen + values.len() * 8 + 1; // 头+width+validity+data+zone
    let mut f = frame_header(ENC_V4_FIXED, values.len() as u32, frame_len as u32, PHYS_I64, flags);
    f.push(8); // width
    if let Some(ns) = nulls {
        let mut bits = vec![0u8; vlen];
        for (i, &n) in ns.iter().enumerate() {
            if n { bits[i / 8] |= 1 << (i % 8); }
        }
        f.extend_from_slice(&bits);
    }
    for &v in values {
        f.extend_from_slice(&v.to_le_bytes());
    }
    f.extend_from_slice(&zone_empty());
    f
}

/// 构造 v4-var STR 列帧（offsets varint 差分）
fn var_str_frame(values: &[Option<&str>]) -> Vec<u8> {
    let has_null = values.iter().any(|v| v.is_none());
    let flags = if has_null { FLAG_HAS_VALIDITY } else { 0 };
    let vlen = if has_null { (values.len() + 7) / 8 } else { 0 };

    // offsets: data_count+1 个（统一口径 F5：base + data_count 个 delta）
    let mut offs = vec![0u32];
    let mut payload: Vec<u8> = vec![];
    for v in values {
        let bytes = v.unwrap_or("").as_bytes();
        payload.extend_from_slice(bytes);
        offs.push(payload.len() as u32);
    }

    let mut f = frame_header(ENC_V4_VAR, values.len() as u32, 0, PHYS_STR, flags);
    // 先算 frame_len：base 4B + deltas + validity + payload + zone
    let mut body: Vec<u8> = u32le(offs[0]).to_vec();
    for w in offs.windows(2) {
        let delta = w[1] - w[0];
        // varint 编码
        let mut d = delta;
        loop {
            let b = (d & 0x7F) as u8;
            d >>= 7;
            if d == 0 {
                body.push(b);
                break;
            } else {
                body.push(b | 0x80);
            }
        }
    }
    if has_null {
        let mut bits = vec![0u8; vlen];
        for (i, v) in values.iter().enumerate() {
            if v.is_none() { bits[i / 8] |= 1 << (i % 8); }
        }
        body.extend_from_slice(&bits);
    }
    body.extend_from_slice(&payload);
    body.extend_from_slice(&zone_empty());

    // 回填 frame_len = 11 + body.len()
    let total = (11 + body.len()) as u32;
    f[5..9].copy_from_slice(&u32le(total));
    f.extend_from_slice(&body);
    f
}

/// 构造 FSST 列帧（手工字节，验证转义流矛盾 F3）
fn fsst_frame(symbols: &[&[u8]], refs: &[u8]) -> Vec<u8> {
    // 值数 = 非转义引用字节数（0x00 转义字节本身不算值，其后续字面量才算……不对：
    // 转义对 [0x00, literal] 整体是 1 个值——本 helper 语义：refs 里每个"值首字节"计 1，
    // 0x00 是值首字节（转义值），literal 是它的附属字节。调用方保证 refs 结构完整。
    // 简化口径：值数 = refs 中非 0x00 且非"被转义附属"的字节数——由调用方以 data_count 参数语义保证。
    // 本 helper 按"每个 0x00 及其后 literal 合计 1 值、其余每字节 1 值"计算：
    let count = {
        let mut n = 0u32;
        let mut i = 0;
        while i < refs.len() {
            if refs[i] == 0x00 { i += 2; } else { i += 1; }
            n += 1;
        }
        n
    };
    // refs 数组语义：每元素 = 1 个引用字节；0x00 后需要跟字面量，调用方保证 refs 含完整字节
    let mut body: Vec<u8> = vec![symbols.len() as u8];
    for s in symbols {
        body.push(s.len() as u8);
        body.extend_from_slice(s);
    }
    body.extend_from_slice(refs);
    body.extend_from_slice(&zone_empty());

    let mut f = frame_header(ENC_FSST, count, (11 + body.len()) as u32, PHYS_STR, 0);
    f.extend_from_slice(&body);
    f
}

/// 构造 FLOAT_XOR 列帧（测试侧 mini 编码器，全局 leading_width）
fn float_xor_frame(values: &[u64], leading_width: u8) -> Vec<u8> {
    let mut bw = BitWriter::new();
    let all_ones = if leading_width >= 64 { u64::MAX } else { (1u64 << leading_width) - 1 };
    for w in values.windows(2) {
        let xor = w[0] ^ w[1];
        if xor == 0 {
            bw.write_bits(all_ones, leading_width);
            bw.write_bits(0, 6);
        } else {
            let lz = xor.leading_zeros() as u8;
            let tz = xor.trailing_zeros() as u8;
            let mlen = 64 - lz - tz;
            debug_assert!(leading_width == 0 || (lz as u64) < all_ones, "lz {} collides with zero-special code", lz);
            bw.write_bits(lz as u64, leading_width);
            bw.write_bits(mlen as u64, 6);
            bw.write_bits(xor >> tz, mlen);
        }
    }
    let bitstream = bw.finish();

    let mut body: Vec<u8> = values[0].to_le_bytes().to_vec();
    body.push(leading_width);
    body.extend_from_slice(&bitstream);
    body.extend_from_slice(&zone_empty());

    let mut f = frame_header(ENC_FLOAT_XOR, values.len() as u32, (11 + body.len()) as u32, PHYS_F64, 0);
    f.extend_from_slice(&body);
    f
}

/// 构造 VECTOR 列帧（f32，可选 ivf）
fn vector_frame(dim: u16, rows: &[Vec<f32>], ivf: Option<(u16, Vec<f32>, Vec<u16>)>) -> Vec<u8> {
    let flags = if ivf.is_some() { FLAG_HAS_IVF } else { 0 };
    let mut body: Vec<u8> = u16le(dim).to_vec();
    body.push(0); // scalar = f32
    for r in rows {
        for &x in r {
            body.extend_from_slice(&x.to_le_bytes());
        }
    }
    if let Some((k, centroids, assignments)) = ivf {
        body.extend_from_slice(&u16le(k));
        for &c in &centroids {
            body.extend_from_slice(&c.to_le_bytes());
        }
        for &a in &assignments {
            body.extend_from_slice(&u16le(a));
        }
    }
    body.extend_from_slice(&zone_empty());

    let count = rows.len() as u32;
    let mut f = frame_header(ENC_VECTOR, count, (11 + body.len()) as u32, PHYS_F64, flags);
    f.extend_from_slice(&body);
    f
}

/// 构造 LIST 列帧（子帧 = fixed i64）
fn list_frame(lists: &[Option<Vec<i64>>]) -> Vec<u8> {
    let flags = if lists.iter().any(|l| l.is_none()) { FLAG_HAS_VALIDITY } else { 0 };
    let vlen = if flags != 0 { (lists.len() + 7) / 8 } else { 0 };

    // offsets: n+1 个
    let mut offs = vec![0u32];
    let mut flat: Vec<i64> = vec![];
    for l in lists {
        if let Some(items) = l {
            flat.extend_from_slice(items);
        }
        offs.push(flat.len() as u32); // null 行 offset 对内容未定义，用当前值即可
    }

    // 子帧：fixed i64（可能 0 行——子帧 data_count=0 时数据区空）
    let child = fixed_i64_frame(&flat, None);
    // 注意：fixed_i64_frame 空数组时 width 字节仍在

    let mut body: Vec<u8> = u32le(offs[0]).to_vec();
    for w in offs.windows(2) {
        let delta = w[1] - w[0];
        let mut d = delta;
        loop {
            let b = (d & 0x7F) as u8;
            d >>= 7;
            if d == 0 { body.push(b); break; } else { body.push(b | 0x80); }
        }
    }
    if flags != 0 {
        let mut bits = vec![0u8; vlen];
        for (i, l) in lists.iter().enumerate() {
            if l.is_none() { bits[i / 8] |= 1 << (i % 8); }
        }
        body.extend_from_slice(&bits);
    }
    body.extend_from_slice(&child);
    body.extend_from_slice(&zone_empty());

    let mut f = frame_header(ENC_LIST, lists.len() as u32, (11 + body.len()) as u32, PHYS_NESTED, flags);
    f.extend_from_slice(&body);
    f
}

/// 构造 STRUCT 列帧（两字段，均 fixed i64）
fn struct_frame_2(names: [&str; 2], col0: &[i64], col1: &[i64]) -> Vec<u8> {
    let c0 = fixed_i64_frame(col0, None);
    let c1 = fixed_i64_frame(col1, None);

    let mut body: Vec<u8> = u16le(2).to_vec();
    for n in names {
        body.extend_from_slice(&u32le(n.len() as u32));
        body.extend_from_slice(n.as_bytes());
    }
    body.extend_from_slice(&c0);
    body.extend_from_slice(&c1);
    body.extend_from_slice(&zone_empty());

    let count = col0.len() as u32;
    let mut f = frame_header(ENC_STRUCT, count, (11 + body.len()) as u32, PHYS_NESTED, 0);
    f.extend_from_slice(&body);
    f
}

/// 构造完整 .pax 文件（v5）
fn build_pax_v5(num_blocks: u32, num_columns: u32, names: &[&str], blocks: &[Vec<u8>], seq: u64) -> Vec<u8> {
    let mut out: Vec<u8> = vec![];
    out.extend_from_slice(b"PAX1");
    out.extend_from_slice(&u32le(5));
    out.extend_from_slice(&u32le(num_blocks));
    out.extend_from_slice(&u32le(num_columns));
    out.extend_from_slice(&u32le(8192));
    out.extend_from_slice(&u32le(8 * 1024 * 1024));
    out.extend_from_slice(&u32le(0)); // reserved
    out.extend_from_slice(&u32le(seq as u32)); // seq_low
    out.extend_from_slice(&u32le((seq >> 32) as u32)); // seq_high
    out.extend_from_slice(&[0, 0]); // flags
    out.extend_from_slice(&[0, 0]); // reserved
    for n in names {
        out.extend_from_slice(&u32le(n.len() as u32));
        out.extend_from_slice(n.as_bytes());
    }
    for b in blocks {
        out.extend_from_slice(b);
    }
    out
}

/// 构造块帧（CRC 实算）
fn build_block(row_count: u32, keys: &[i64], deleted: &[u8], frames: &[Vec<u8>]) -> Vec<u8> {
    // 布局：[CRC][block_len][row_count][keys][deleted][frames]
    // block_len 口径（spec §4.2）：从 block_len 字段自身起至块尾（含自身 4B）
    let mut after_len: Vec<u8> = u32le(row_count).to_vec();
    for &k in keys {
        after_len.extend_from_slice(&k.to_le_bytes());
    }
    after_len.extend_from_slice(deleted);
    for f in frames {
        after_len.extend_from_slice(f);
    }
    let block_len = (4 + after_len.len()) as u32; // 含 block_len 字段自身

    let mut payload: Vec<u8> = u32le(block_len).to_vec();
    payload.extend_from_slice(&after_len);
    // CRC 覆盖 = block_len 字段起至块尾（不含 CRC 自身）
    let crc = Crc32::new().checksum(&payload);
    let mut out: Vec<u8> = u32le(crc).to_vec();
    out.extend_from_slice(&payload);
    out
}

/// 构造 idx v3（stats_mode=3）
fn build_idx_v3(seq: u64, entries: &[(u64, u32, i64, i64)], col_ids: &[u32], blooms: &[(bool, &[u8])]) -> Vec<u8> {
    build_idx_v3_with_stats(seq, entries, col_ids, blooms, None)
}

fn build_idx_v3_with_stats(seq: u64, entries: &[(u64, u32, i64, i64)], col_ids: &[u32], blooms: &[(bool, &[u8])], col_stats: Option<&[(u32, u32)]>) -> Vec<u8> {
    let mut out: Vec<u8> = vec![];
    out.extend_from_slice(b"PXI1");
    out.extend_from_slice(&u32le(3));
    out.extend_from_slice(&seq.to_le_bytes());
    out.push(STATS_MODE_BLOOM);
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&u32le(entries.len() as u32));
    // header_crc 占位后填
    out.extend_from_slice(&u32le(0));

    // bloom 参数 11B
    out.extend_from_slice(&u16le(10)); // bits_per_key
    out.extend_from_slice(&42u64.to_le_bytes()); // hash_seed
    out.push(0); // algo

    // 基表
    for &(off, blen, kmin, kmax) in entries {
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&u32le(blen));
        out.extend_from_slice(&kmin.to_le_bytes());
        out.extend_from_slice(&kmax.to_le_bytes());
    }

    // 统计节头
    out.extend_from_slice(&u32le(col_ids.len() as u32));
    for &c in col_ids {
        out.extend_from_slice(&u32le(c));
    }

    // bloom 条目
    for &(present, bytes) in blooms {
        out.push(if present { 1 } else { 0 });
        if present {
            out.extend_from_slice(&u32le(bytes.len() as u32));
            out.extend_from_slice(bytes);
        }
    }

    // 列统计节（v1.13）：stat_cols + 每列 num_blocks 条 (null, distinct)
    // col_stats 语义：扁平 [(null,distinct); num_blocks]，每列一段
    if let Some(per_col) = col_stats {
        out.extend_from_slice(&u32le(per_col.len() as u32));
        for _col in 0..per_col.len() {
            for &(n, d) in per_col {
                out.extend_from_slice(&u32le(n));
                out.extend_from_slice(&u32le(d));
            }
        }
    }

    // 回填 header_crc（覆盖前 24B）
    let crc = Crc32::new().checksum(&out[0..24]);
    out[24..28].copy_from_slice(&u32le(crc));
    out
}

// ============================================================================
// 锚点①：文件级 —— magic + version 分流 → 32B/40B 头 → seq 配对
// ============================================================================

#[test]
fn anchor1_v5_header_40b_byte_example() {
    // plan46 §4.1 字节级示例：2 块 3 列，seq=1
    let mut data: Vec<u8> = vec![
        0x50, 0x41, 0x58, 0x31, // magic "PAX1"
        0x05, 0x00, 0x00, 0x00, // version = 5
        0x02, 0x00, 0x00, 0x00, // num_blocks = 2
        0x03, 0x00, 0x00, 0x00, // num_columns = 3
        0x00, 0x20, 0x00, 0x00, // block_rows = 8192
        0x00, 0x00, 0x80, 0x00, // block_bytes = 8MB (0x800000 LE)
        0x00, 0x00, 0x00, 0x00, // reserved
        0x01, 0x00, 0x00, 0x00, // seq_low = 1
        0x00, 0x00, 0x00, 0x00, // seq_high = 0
        0x00, 0x00, // flags
        0x00, 0x00, // reserved
    ];
    // 列名节：3 列
    for n in ["id", "name", "score"] {
        data.extend_from_slice(&u32le(n.len() as u32));
        data.extend_from_slice(n.as_bytes());
    }

    let f = PaxFile::parse_pax(&data).unwrap();
    assert_eq!(f.header.version, 5);
    assert_eq!(f.header.num_blocks, 2);
    assert_eq!(f.header.num_columns, 3);
    assert_eq!(f.header.block_rows, 8192);
    assert_eq!(f.header.block_bytes, 8 * 1024 * 1024);
    assert_eq!(f.header.seq_u64(), 1);
    assert_eq!(f.column_names, vec!["id", "name", "score"]);
}

#[test]
fn anchor1_v4_header_32b_transition_path() {
    // v4：32B 头（前 24B 与 v5 同布局，24-31 为 reserved 8B）
    let mut data: Vec<u8> = vec![
        0x50, 0x41, 0x58, 0x31,
        0x04, 0x00, 0x00, 0x00, // version = 4
        0x01, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00,
        0x00, 0x20, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x80,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // v4 reserved 8B
    ];
    data.extend_from_slice(&u32le(1));
    data.extend_from_slice(b"c");

    let f = PaxFile::parse_pax(&data).unwrap();
    assert_eq!(f.header.version, 4);
    assert_eq!(f.header.seq_u64(), 0); // v4 无 seq
}

#[test]
fn anchor1_error_paths() {
    // version<4 → 响亮报错（指向迁移工具）
    let mut v3 = vec![0x50, 0x41, 0x58, 0x31];
    v3.extend_from_slice(&u32le(3));
    v3.extend_from_slice(&[0u8; 24]);
    match PaxFile::parse_pax(&v3) {
        Err(PaxError::UnsupportedVersion(3)) => {}
        other => panic!("expected UnsupportedVersion(3), got {:?}", other.map(|_| ())),
    }

    // version>5 → 响亮报错
    let mut v6 = vec![0x50, 0x41, 0x58, 0x31];
    v6.extend_from_slice(&u32le(6));
    v6.extend_from_slice(&[0u8; 32]);
    assert!(matches!(PaxFile::parse_pax(&v6), Err(PaxError::UnsupportedVersion(6))));

    // 坏 magic → 响亮报错
    let mut bad = vec![0x50, 0x41, 0x58, 0x32];
    bad.extend_from_slice(&u32le(5));
    bad.extend_from_slice(&[0u8; 32]);
    assert!(matches!(PaxFile::parse_pax(&bad), Err(PaxError::InvalidMagic(_))));

    // 列名非法 UTF-8 → 响亮报错（§7.9 点名：UTF-8 截断）
    let mut bad_utf8: Vec<u8> = vec![0x50, 0x41, 0x58, 0x31];
    bad_utf8.extend_from_slice(&u32le(5)); // version
    bad_utf8.extend_from_slice(&u32le(0)); // num_blocks
    bad_utf8.extend_from_slice(&u32le(1)); // num_columns = 1（才会读列名）
    bad_utf8.extend_from_slice(&u32le(8192));
    bad_utf8.extend_from_slice(&u32le(8 * 1024 * 1024));
    bad_utf8.extend_from_slice(&[0u8; 16]); // reserved + seq + flags 区
    bad_utf8.extend_from_slice(&u32le(2));
    bad_utf8.extend_from_slice(&[0xFF, 0xFE]); // 非法 UTF-8 续字节
    assert!(matches!(PaxFile::parse_pax(&bad_utf8), Err(PaxError::InvalidUtf8 { .. })));
}

#[test]
fn anchor2_seq_pairing() {
    let block = build_block(1, &[1], &[0], &[fixed_i64_frame(&[10], None)]);
    let pax = build_pax_v5(1, 1, &["c"], &[block], 7);
    let idx = build_idx_v3_with_stats(7, &[(0, 4, 1, 1)], &[0], &[(false, &[])], Some(&[(0, 1)]));

    let pf = PaxFile::parse_pax(&pax).unwrap();
    let ix = IdxFile::parse(&idx).unwrap();
    check_pairing(&pf.header, &ix).unwrap();

    // seq 不配对 → 响亮报错
    let idx_bad = build_idx_v3_with_stats(8, &[(0, 4, 1, 1)], &[0], &[(false, &[])], Some(&[(0, 1)]));
    let ix_bad = IdxFile::parse(&idx_bad).unwrap();
    match check_pairing(&pf.header, &ix_bad) {
        Err(PaxError::SeqMismatch { pax_seq: 7, idx_seq: 8 }) => {}
        other => panic!("expected SeqMismatch, got {:?}", other.map(|_| ())),
    }

    // num_blocks 不配对 → 响亮报错
    let mut idx_nb = build_idx_v3_with_stats(7, &[(0, 4, 1, 1), (64, 4, 2, 2)], &[0], &[(false, &[]), (false, &[])], Some(&[(0, 1), (0, 1)]));
    // 改 .pax num_blocks=2 但只有 1 块数据——直接构造配对错：
    let _ = &mut idx_nb;
    let ix_nb = IdxFile::parse(&idx_nb).unwrap();
    assert!(check_pairing(&pf.header, &ix_nb).is_err());
}

// ============================================================================
// 锚点②：块级 —— idx 基表 → 跳块 → block_len + mask bit31
// ============================================================================

#[test]
fn anchor2_block_crc_and_walk() {
    let f1 = fixed_i64_frame(&[10, 20, 30], None);
    let block = build_block(3, &[1, 2, 3], &[0b00000001], &[f1]); // 行0已删
    let pax = build_pax_v5(1, 1, &["c"], &[block], 1);

    let pf = PaxFile::parse_pax(&pax).unwrap();
    let blocks = pf.iter_blocks();
    assert_eq!(blocks.len(), 1);
    let mut b = blocks.into_iter().next().unwrap().unwrap();
    assert_eq!(b.row_count, 3);
    assert_eq!(b.keys, vec![1, 2, 3]);
    assert_eq!(b.deleted, vec![0b00000001]);
    b.parse_columns(1).unwrap();
    match &b.column_frames[0].decoded {
        DecodedColumn::I64(v) => assert_eq!(v, &vec![Some(10), Some(20), Some(30)]),
        other => panic!("expected I64, got {:?}", std::mem::discriminant(other)),
    }

    // CRC 破坏 → 响亮报错（不静默）
    let mut corrupted = pax.clone();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    let pf_bad = PaxFile::parse_pax(&corrupted).unwrap();
    match pf_bad.iter_blocks().into_iter().next().unwrap() {
        Err(PaxError::BlockCrcMismatch { .. }) => {}
        other => panic!("expected BlockCrcMismatch, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn anchor2_idx_v3_full_walk() {
    // 基表条目：offset/block_len/key_min/key_max + overlaps bit31
    let idx = build_idx_v3_with_stats(
        5,
        &[(64, 0x8000_0010, 1, 9), (128, 0x20, 10, 20)], // 第一条 bit31=overlaps
        &[0, 2],
        &[(true, &[0xAA, 0xBB]), (false, &[]), (true, &[0xCC]), (false, &[])],
        Some(&[(1, 3), (0, 5)]), // 列0/列1 各 2 块（相同数据示意）
    );
    let ix = IdxFile::parse(&idx).unwrap();
    assert_eq!(ix.header.seq, 5);
    // v1.13 列统计节：2 列 × 2 块
    let cs = &ix.stats.as_ref().unwrap().column_stats;
    assert_eq!(cs.len(), 2);
    // 构造器语义：每列复用同一 per_col 序列（helper 只服务结构验证）
    assert_eq!(cs[0].entries, vec![(1, 3), (0, 5)]); // 列0 块0/块1
    assert_eq!(cs[1].entries, vec![(1, 3), (0, 5)]); // 列1 同
    assert_eq!(ix.header.num_blocks, 2);
    assert_eq!(ix.base_entries.len(), 2);
    // bit31 mask 语义：overlaps=true，有效长度 0x10
    assert!(ix.base_entries[0].overlaps);
    assert_eq!(ix.base_entries[0].block_len, 0x10);
    assert!(!ix.base_entries[1].overlaps);
    assert_eq!(ix.base_entries[0].key_min, 1);
    assert_eq!(ix.base_entries[1].key_max, 20);
    let s = ix.stats.as_ref().unwrap();
    assert_eq!(s.bits_per_key, 10);
    assert_eq!(s.hash_seed, 42);
    assert_eq!(s.algo, 0);
    assert_eq!(s.indexed_columns, vec![0, 2]);
    assert_eq!(s.bloom_entries.len(), 4); // 2 块 × 2 列
    assert!(s.bloom_entries[0].is_present);
    assert_eq!(s.bloom_entries[0].bitmap, vec![0xAA, 0xBB]);
    assert!(!s.bloom_entries[1].is_present);

    // idx 头 CRC 破坏 → 响亮报错
    let mut bad = idx.clone();
    bad[10] ^= 0xFF; // 打坏 seq 字段（在前 24B 内）
    match IdxFile::parse(&bad) {
        Err(PaxError::IdxCrcMismatch { .. }) => {}
        other => panic!("expected IdxCrcMismatch, got {:?}", other.map(|_| ())),
    }
}

// ============================================================================
// 锚点③：列帧级 —— 公共头 11B → enc 分发 → flags → 附录 E 矩阵
// ============================================================================

#[test]
fn anchor3_frame_len_consistency() {
    // frame_len 声明过大 → EOF 响亮报错（不会越界读到下一帧）
    let mut f = fixed_i64_frame(&[1, 2], None);
    let declared = u32::from_le_bytes(f[5..9].try_into().unwrap());
    f[5..9].copy_from_slice(&u32le(declared + 100));
    match ColumnFrame::parse(&f, 2) {
        Err(PaxError::UnexpectedEof { .. }) => {}
        other => panic!("expected EOF, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn anchor3_appendix_e_matrix_rejects() {
    // 非法组合逐格验证（附录 E 矩阵）
    let mk = |enc: u8, phys: u8| {
        let mut f = frame_header(enc, 1, 13, phys, 0);
        f.extend_from_slice(&[8]); // width
        f.extend_from_slice(&1i64.to_le_bytes());
        f.extend_from_slice(&zone_empty());
        f
    };

    // STR(10)+fixed(6) → 拒绝（STR 只收 var/dict/FSST）
    assert!(matches!(
        ColumnFrame::parse(&mk(ENC_V4_FIXED, PHYS_STR), 1),
        Err(PaxError::InvalidPhysEncCombo { phys: 10, enc: 6 })
    ));
    // I64(0)+FSST(11) → 拒绝（FSST 只收 STR）
    assert!(matches!(
        ColumnFrame::parse(&mk(ENC_FSST, PHYS_I64), 1),
        Err(PaxError::InvalidPhysEncCombo { phys: 0, enc: 11 })
    ));
    // I64(0)+FLOAT_XOR(10) → 拒绝（FLOAT_XOR 只收 F32/F64）
    assert!(matches!(
        ColumnFrame::parse(&mk(ENC_FLOAT_XOR, PHYS_I64), 1),
        Err(PaxError::InvalidPhysEncCombo { phys: 0, enc: 10 })
    ));
    // NESTED(25)+fixed(6) → 拒绝（NESTED 只收 LIST/STRUCT）
    assert!(matches!(
        ColumnFrame::parse(&mk(ENC_V4_FIXED, PHYS_NESTED), 1),
        Err(PaxError::InvalidPhysEncCombo { phys: 25, enc: 6 })
    ));
}

#[test]
fn anchor3_retired_and_unknown_enc() {
    // 退役 enc 0-5 → "retired format" 响亮报错
    let f = frame_header(5, 1, 12, 0, 0);
    match ColumnFrame::parse(&f, 1) {
        Err(PaxError::UnknownEncoding { enc_tag: 5, hint }) => {
            assert!(hint.contains("retired"));
        }
        other => panic!("expected retired UnknownEncoding, got {:?}", other.map(|_| ())),
    }
    // 未知 enc 15+ → "reserved" 响亮报错（§4.7.2：不猜布局，建议升级）
    let f = frame_header(15, 1, 12, 0, 0);
    match ColumnFrame::parse(&f, 1) {
        Err(PaxError::UnknownEncoding { enc_tag: 15, hint }) => {
            assert!(hint.contains("reserved"));
        }
        other => panic!("expected reserved UnknownEncoding, got {:?}", other.map(|_| ())),
    }
}

// ============================================================================
// 锚点④：特殊帧 —— FLOAT_XOR 位流 / FSST 转义流 / VECTOR ivf
// ============================================================================

#[test]
fn anchor4_float_xor_nan_payload_roundtrip() {
    // NaN payload 保真（§7.9 点名歧义）：编解码必须逐位相等
    // NaN1 = quiet NaN + payload 0x42；NaN2 = 不同 payload
    let nan1 = 0x7FF8_0000_0000_0042u64;
    let nan2 = 0x7FF8_0000_DEAD_0001u64;
    let vals = [1.5f64.to_bits(), nan1, nan2, 1.5f64.to_bits(), 2.25f64.to_bits()];
    let frame = float_xor_frame(&vals, 8); // lw=8：全1=255 > 63 不会撞特殊码

    let (cf, used) = ColumnFrame::parse(&frame, 5).unwrap();
    assert_eq!(used, frame.len());
    match cf.decoded {
        DecodedColumn::F64(v) => {
            assert_eq!(v.len(), 5);
            assert_eq!(v[0], Some(1.5));
            // NaN payload 逐位保真
            assert_eq!(v[1].unwrap().to_bits(), nan1, "NaN1 payload must roundtrip bitwise");
            assert_eq!(v[2].unwrap().to_bits(), nan2, "NaN2 payload must roundtrip bitwise");
            assert_eq!(v[3], Some(1.5)); // NaN2→1.5 的 xor 正常解码
            assert_eq!(v[4], Some(2.25));
        }
        other => panic!("expected F64, got {:?}", std::mem::discriminant(&other)),
    }

    // 0 值特殊码路径（重复值）：全1计数 + mlen=0 → 复位前值
    let dupes = [7.0f64.to_bits(), 7.0f64.to_bits(), 9.5f64.to_bits()];
    let (cf2, _) = ColumnFrame::parse(&float_xor_frame(&dupes, 6), 3).unwrap();
    match cf2.decoded {
        DecodedColumn::F64(v) => {
            assert_eq!(v[1], Some(7.0)); // xor=0 走特殊码
            assert_eq!(v[2], Some(9.5));
        }
        other => panic!("expected F64, got {:?}", std::mem::discriminant(&other)),
    }
}

#[test]
fn anchor4_float_xor_leading_width_validation() {
    // F8：lw=0 且 count>1 → 响亮报错；lw 超上限 → 响亮报错
    let vals = [1.0f64.to_bits(), 2.0f64.to_bits()];
    let frame = float_xor_frame(&vals, 0);
    assert!(matches!(ColumnFrame::parse(&frame, 2), Err(PaxError::FormatViolation(_))));

    let frame = float_xor_frame(&vals, 64); // f64 上限 63
    assert!(matches!(ColumnFrame::parse(&frame, 2), Err(PaxError::FormatViolation(_))));
}

#[test]
fn anchor4_fsst_escape_and_null_byte_example() {
    // 字节级示例：
    //   sym_count=1, sym_1 = "abc"
    //   ref_stream = 01 00 78 FF 01
    //   → 值 = "abc", "x"(转义字面量 0x78), null(0xFF), "abc"
    // F3 实证：ref_stream 字节数 5 > data_count 4（转义值占 2B）——
    // spec "ref_stream 长度 = data_count" 与转义语义矛盾，读侧必须按值数消费
    let refs: &[u8] = &[0x01, 0x00, 0x78, 0xFF, 0x01];
    let frame = fsst_frame(&[b"abc"], refs);
    let (cf, _) = ColumnFrame::parse(&frame, 4).unwrap();
    match cf.decoded {
        DecodedColumn::Str(v) => {
            assert_eq!(v[0], Some("abc".to_string()));
            assert_eq!(v[1], Some("x".to_string()));
            assert_eq!(v[2], None);
            assert_eq!(v[3], Some("abc".to_string()));
        }
        other => panic!("expected Str, got {:?}", std::mem::discriminant(&other)),
    }
}

#[test]
fn anchor4_fsst_symbol_validation() {
    // sym len=0 → 响亮报错
    let mut f = frame_header(ENC_FSST, 1, 0, PHYS_STR, 0);
    f.push(1); // sym_count=1
    f.push(0); // sym len=0 非法
    f.push(1); // ref
    set_len(&mut f);
    assert!(matches!(ColumnFrame::parse(&f, 1), Err(PaxError::FsstSymLenInvalid { sym_len: 0 })));

    // sym len=9 → 响亮报错
    let mut f2 = frame_header(ENC_FSST, 1, 0, PHYS_STR, 0);
    f2.push(1);
    f2.push(9);
    f2.extend_from_slice(&[0x61; 9]);
    f2.push(1);
    set_len(&mut f2);
    assert!(matches!(ColumnFrame::parse(&f2, 1), Err(PaxError::FsstSymLenInvalid { sym_len: 9 })));

    // sym_count=255 → 响亮报错（0x00/0xFF 各占一格，上限 254）
    let mut f3 = frame_header(ENC_FSST, 1, 0, PHYS_STR, 0);
    f3.push(255);
    f3.push(1);
    set_len(&mut f3);
    assert!(matches!(ColumnFrame::parse(&f3, 1), Err(PaxError::FsstSymCountExceeded { sym_count: 255 })));
}

#[test]
fn anchor4_vector_with_ivf_byte_example() {
    // dim=2, f32, 2 行 + ivf(k=1)
    // 字节级：公共头 flags=0x02 → dim 0200 → scalar 00 → payload 8×4B → k 0100 → centroids 2×4B → assignments 2×2B → zone 00
    let rows = [vec![1.0, 2.0], vec![3.0, 4.0]];
    let frame = vector_frame(2, &rows, Some((1, vec![0.5, 0.5], vec![0, 0xFFFF])));
    let (cf, used) = ColumnFrame::parse(&frame, 2).unwrap();
    assert_eq!(used, frame.len());
    match cf.decoded {
        DecodedColumn::Vector { dim, scalar, data, ivf } => {
            assert_eq!(dim, 2);
            assert_eq!(scalar, 0);
            assert_eq!(data[0].as_ref().unwrap().len(), 8); // 2 dim × 4B
            let v0 = data[0].as_ref().unwrap();
            assert_eq!(f32::from_le_bytes(v0[0..4].try_into().unwrap()), 1.0);
            assert_eq!(f32::from_le_bytes(v0[4..8].try_into().unwrap()), 2.0);
            let ivf = ivf.unwrap();
            assert_eq!(ivf.k, 1);
            assert_eq!(ivf.centroids, vec![0.5, 0.5]);
            assert_eq!(ivf.assignments, vec![Some(0), None]); // 0xFFFF = null 哨兵
        }
        other => panic!("expected Vector, got {:?}", std::mem::discriminant(&other)),
    }

    // scalar=5 → 响亮报错
    let mut bad = frame_header(ENC_VECTOR, 1, 0, PHYS_F64, 0);
    bad.extend_from_slice(&u16le(2));
    bad.push(5);
    set_len(&mut bad);
    assert!(matches!(ColumnFrame::parse(&bad, 1), Err(PaxError::VectorScalarTypeInvalid { scalar_type: 5 })));
}

// ============================================================================
// 锚点③补充：v4-var / forbp / dict 全解码
// ============================================================================

#[test]
fn anchor3_var_str_with_nulls_and_multibyte_varint() {
    // 值：["ab", null, "cdefg"]，跨字节 varint delta
    let frame = var_str_frame(&[Some("ab"), None, Some("cdefg")]);
    let (cf, used) = ColumnFrame::parse(&frame, 3).unwrap();
    assert_eq!(used, frame.len());
    match cf.decoded {
        DecodedColumn::Str(v) => {
            assert_eq!(v[0], Some("ab".to_string()));
            assert_eq!(v[1], None);
            assert_eq!(v[2], Some("cdefg".to_string()));
        }
        other => panic!("expected Str, got {:?}", std::mem::discriminant(&other)),
    }

    // 多字节 varint：构造 >16383 的 offset 差（payload 足够大）
    let big = "x".repeat(20000);
    let vals = [Some("a"), Some(big.as_str())];
    let frame2 = var_str_frame(&vals);
    let (cf2, _) = ColumnFrame::parse(&frame2, 2).unwrap();
    match cf2.decoded {
        DecodedColumn::Str(v) => assert_eq!(v[1].as_ref().unwrap().len(), 20000),
        other => panic!("expected Str, got {:?}", std::mem::discriminant(&other)),
    }
}

#[test]
fn anchor3_forbp_bit_packing_cross_byte() {
    // forbp：base=10, bit_width=4, 值 = base + 打包位
    // 位流跨字节：4 值 × 4 位 = 16 位 = 2 字节
    let mut f = frame_header(ENC_FORBP, 4, 0, PHYS_I64, 0);
    f.extend_from_slice(&10i64.to_le_bytes()); // base
    f.push(4); // bit_width
    // packed: 0,1,15,5 → byte0 = 0 | 1<<4 = 0x10；byte1 = 15 | 5<<4 = 0x5F
    f.extend_from_slice(&[0x10, 0x5F]);
    f.extend_from_slice(&zone_empty());
    set_len(&mut f);

    let (cf, used) = ColumnFrame::parse(&f, 4).unwrap();
    assert_eq!(used, f.len());
    match cf.decoded {
        DecodedColumn::I64(v) => assert_eq!(v, vec![Some(10), Some(11), Some(25), Some(15)]),
        other => panic!("expected I64, got {:?}", std::mem::discriminant(&other)),
    }
}

#[test]
fn anchor3_dict_codes_and_null_code_zero() {
    // dict：codebook ["A","B"]，codes 1,2,2,1 → A,B,B,A（无 validity）
    let mut f = frame_header(ENC_DICT, 4, 0, PHYS_STR, 0);
    f.extend_from_slice(&u32le(2)); // distinct
    f.push(1); f.extend_from_slice(b"A");
    f.push(1); f.extend_from_slice(b"B");
    f.extend_from_slice(&[1, 2, 2, 1]); // codes u8
    f.extend_from_slice(&zone_empty());
    set_len(&mut f);

    let (cf, _) = ColumnFrame::parse(&f, 4).unwrap();
    match cf.decoded {
        DecodedColumn::Str(v) => {
            assert_eq!(v, vec![Some("A".into()), Some("B".into()), Some("B".into()), Some("A".into())]);
        }
        other => panic!("expected Str, got {:?}", std::mem::discriminant(&other)),
    }

    // 带 validity：null 行码 = 0（codebook 0 号保留给 null）
    let mut f2 = frame_header(ENC_DICT, 3, 0, PHYS_STR, FLAG_HAS_VALIDITY);
    f2.extend_from_slice(&u32le(2));
    f2.push(1); f2.extend_from_slice(b"A");
    f2.push(1); f2.extend_from_slice(b"B");
    f2.push(0b010); // 行1 null
    f2.extend_from_slice(&[1, 0, 2]); // A, null, B
    f2.extend_from_slice(&zone_empty());
    set_len(&mut f2);

    let (cf2, _) = ColumnFrame::parse(&f2, 3).unwrap();
    match cf2.decoded {
        DecodedColumn::Str(v) => {
            assert_eq!(v[0], Some("A".into()));
            assert_eq!(v[1], None);
            assert_eq!(v[2], Some("B".into()));
        }
        other => panic!("expected Str, got {:?}", std::mem::discriminant(&other)),
    }
}

// ============================================================================
// 锚点⑤：删除合并 —— 三层公式 + key→row 映射
// ============================================================================

#[test]
fn anchor5_three_layer_delete_merge() {
    // keys=[10,20,30,40,50,60,70,80]，位图删行 {0,1,3}，内存层删 key=60(行5)，WAL 删 key=80(行7)
    let deleted = [0b0000_1011u8];
    let mut visible = vec![true; 8];
    // 持久层
    for (i, &byte) in deleted.iter().enumerate() {
        for bit in 0..8u8 {
            let row = i * 8 + bit as usize;
            if row < 8 && byte & (1 << bit) != 0 { visible[row] = false; }
        }
    }
    // key→row 映射步（F2：spec 公式隐含此步未写明；keys 升序可二分）
    let keys: Vec<i64> = (1..=8).map(|i| i * 10).collect();
    let map_key = |k: i64| keys.iter().position(|&x| x == k);
    for k in [60i64] { if let Some(r) = map_key(k) { visible[r] = false; } }
    for k in [80i64] { if let Some(r) = map_key(k) { visible[r] = false; } }

    assert_eq!(visible, vec![false, false, true, false, true, false, true, false]);
    // 可见行 = {2,4,6} = ¬({0,1,3} ∪ {60} ∪ {80})

    // key 不在本块 → 无操作非报错（删除集是表级，跨块语义）
    assert_eq!(map_key(999), None);
}

// ============================================================================
// 锚点⑦：嵌套帧 —— LIST/STRUCT 真递归 + 深度上限
// ============================================================================

#[test]
fn anchor7_list_real_recursion() {
    // 字节级示例：lists = [[10,20],[30],[],null]
    // offsets = [0,2,3,3,3]（n+1=5 个；null 行 offset 对内容未定义）
    // 子帧 = fixed i64 count=3（data_count = offsets[n] = 3）
    let frame = list_frame(&[Some(vec![10, 20]), Some(vec![30]), Some(vec![]), None]);
    let (cf, used) = ColumnFrame::parse(&frame, 4).unwrap();
    assert_eq!(used, frame.len());
    match &cf.decoded {
        DecodedColumn::List(rows) => {
            assert_eq!(rows.len(), 4);
            assert!(rows[3].is_none()); // null 行
            let l0 = rows[0].as_ref().unwrap();
            match l0.child.as_ref() {
                DecodedColumn::I64(v) => assert_eq!(v[0], Some(10)),
                other => panic!("expected I64 child, got {:?}", std::mem::discriminant(other)),
            }
        }
        other => panic!("expected List, got {:?}", std::mem::discriminant(other)),
    }
}

#[test]
fn anchor7_struct_real_recursion_and_dup_names() {
    // 字节级示例：STRUCT { id: i64, v: i64 }，2 行
    let frame = struct_frame_2(["id", "v"], &[1, 2], &[10, 20]);
    let (cf, used) = ColumnFrame::parse(&frame, 2).unwrap();
    assert_eq!(used, frame.len());
    match &cf.decoded {
        DecodedColumn::Struct(rows) => {
            assert_eq!(rows.len(), 2);
            let s = rows[0].as_ref().unwrap();
            assert_eq!(s.fields.len(), 2);
            assert_eq!(s.fields[0].0, "id");
            assert!(matches!(s.fields[1].1, DecodedColumn::I64(_)));
        }
        other => panic!("expected Struct, got {:?}", std::mem::discriminant(other)),
    }

    // 字段名重复 → 响亮报错
    let dup = struct_frame_2(["id", "id"], &[1], &[2]);
    assert!(matches!(ColumnFrame::parse(&dup, 1), Err(PaxError::DuplicateFieldName(ref n)) if n == "id"));

    // field_count=0 → 响亮报错
    let mut zero = frame_header(ENC_STRUCT, 1, 0, PHYS_NESTED, 0);
    zero.extend_from_slice(&u16le(0));
    zero.extend_from_slice(&zone_empty());
    set_len(&mut zero);
    assert!(matches!(ColumnFrame::parse(&zero, 1), Err(PaxError::StructFieldCountZero)));
}

#[test]
fn anchor7_depth_limit_32() {
    // 嵌套链构造（每层 LIST count=0，子帧 data_count 恒 0，结构自洽）：
    //   L0 = LIST(count=0){ base=0, 子帧 = 空 fixed 帧 }
    //   Ln = LIST(count=0){ base=0, 子帧 = L(n-1) }
    // 深度计数：L1 进入时 depth=0 … Ln 进入时 depth=n-1；≥32 报错
    let empty_fixed = fixed_i64_frame(&[], None);
    let wrap = |inner: Vec<u8>| {
        let mut body: Vec<u8> = u32le(0u32).to_vec(); // base=0，无 delta（count=0）
        body.extend_from_slice(&inner);
        body.extend_from_slice(&zone_empty());
        let mut f = frame_header(ENC_LIST, 0, (11 + body.len()) as u32, PHYS_NESTED, 0);
        f.extend_from_slice(&body);
        f
    };

    // 33 层 → 第 33 层进入时 depth=32 → 响亮报错
    let mut deep = wrap(empty_fixed.clone());
    for _ in 1..33 {
        deep = wrap(deep);
    }
    match ColumnFrame::parse(&deep, 0) {
        Err(PaxError::NestedDepthExceeded { depth, max: 32 }) => assert!(depth >= 32),
        other => panic!("expected NestedDepthExceeded, got {:?}", other.map(|_| ())),
    }

    // 32 层 → 通过（最深一层 depth=31）
    let mut ok32 = wrap(empty_fixed);
    for _ in 1..32 {
        ok32 = wrap(ok32);
    }
    let r = ColumnFrame::parse(&ok32, 0);
    assert!(r.is_ok(), "32-layer nesting must parse, got {:?}", r.map(|_| ()).err());
}

// ============================================================================
// 端到端：完整文件 2 块 × 2 列 + idx 走查
// ============================================================================

#[test]
fn end_to_end_two_blocks_two_columns_with_idx() {
    let f0 = fixed_i64_frame(&[10, 20], None);
    let s0 = var_str_frame(&[Some("hello"), Some("world")]);
    let f1 = fixed_i64_frame(&[30], None);
    let s1 = var_str_frame(&[Some("!")]);

    let b0 = build_block(2, &[1, 2], &[0], &[f0, s0]);
    let b1 = build_block(1, &[3], &[0], &[f1, s1]);
    let pax = build_pax_v5(2, 2, &["id", "name"], &[b0.clone(), b1.clone()], 100);

    // idx 基表 offset 需要与真实块位置对齐：头 40B + 列名 (4+2)+(4+4) = 54B
    let off0 = 54u64;
    let off1 = off0 + b0.len() as u64;
    let idx = build_idx_v3_with_stats(100, &[(off0, b0.len() as u32, 1, 2), (off1, b1.len() as u32, 3, 3)], &[0], &[(true, &[0xFF]), (false, &[])], Some(&[(0, 2), (0, 1)]));

    let pf = PaxFile::parse_pax(&pax).unwrap();
    let ix = IdxFile::parse(&idx).unwrap();
    check_pairing(&pf.header, &ix).unwrap();

    // idx 基表 offset 与实际块位置逐一对齐（配对校验的强化版）
    for (e, blk) in ix.base_entries.iter().zip(pf.iter_blocks()) {
        let b = blk.unwrap();
        let _ = b;
        // BaseEntry.offset 指向 .pax 中的块首——这里以解析成功 + 长度对齐为准
        assert_eq!(e.block_len as u64, if e.offset == off0 { b0.len() as u64 } else { b1.len() as u64 });
    }

    // 全文件块遍历
    let blocks = pf.iter_blocks();
    assert_eq!(blocks.len(), 2);
    let mut b0p = match blocks.into_iter().next().unwrap() { Ok(b) => b, Err(e) => panic!("{}", e) };
    b0p.parse_columns(2).unwrap();
    match &b0p.column_frames[1].decoded {
        DecodedColumn::Str(v) => assert_eq!(v[0], Some("hello".to_string())),
        other => panic!("expected Str, got {:?}", std::mem::discriminant(other)),
    }
}

// ============================================================================
// 底层设施回归（位流边界 / varint 溢出 / CRC 向量）
// ============================================================================

#[test]
fn varint_5byte_max_and_6byte_overflow() {
    let (v, used) = pks_format::varint_u32_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).unwrap();
    assert_eq!(v, u32::MAX);
    assert_eq!(used, 5);

    // 6 字节继续 → 溢出响亮报错（§7.9 点名歧义关闭）
    assert!(pks_format::varint_u32_from_slice(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]).is_err());
}

#[test]
fn bitreader_lsb_first_cross_byte() {
    // 22 = 0b10110, 12 = 0b01100；5+5 位跨字节
    // bit0..4=22 (LSB-first: 0,1,1,0,1), bit5..9=12 (0,0,1,1,0)
    // byte0 = 0b1001_0110 = 0x96（bit7=1 是 12 的 bit2），byte1 bit0=1
    let data = [0x96, 0b01];
    let mut br = BitReader::new(&data);
    assert_eq!(br.read_bits(5).unwrap(), 22);
    assert_eq!(br.read_bits(5).unwrap(), 12);
    assert_eq!(br.bits_consumed(), 10);
}

#[test]
fn crc32_standard_vector() {
    assert_eq!(Crc32::new().checksum(b"123456789"), 0xCBF43926);
}

// ============================================================================
// batch-4c-3 兼容性修复契约：DEC128 scale 前置【新旧格式歧义消解】
// （flen 字节账目唯一可判：两解释 zm 尾段恰差 1，{1,41} 无相邻对）
// ============================================================================

#[test]
fn dec128_forbp_legacy_no_scale_and_new_scale() {
    // legacy 帧（2025-09 批量迁移文件实况：无 scale 字节）：base=100, bw=4，
    // 值 = 100,101,102 → packed [0x10, 0x02]，zm 1B
    let mut f = frame_header(ENC_FORBP, 3, 0, PHYS_DEC128, 0);
    let base: i128 = 100;
    f.extend_from_slice(&base.to_le_bytes()[..16]);
    f.push(4); // bit_width
    f.extend_from_slice(&[0x10, 0x02]);
    f.extend_from_slice(&zone_empty());
    set_len(&mut f);
    let (cf, used) = ColumnFrame::parse(&f, 3).unwrap();
    assert_eq!(used, f.len());
    match cf.decoded {
        DecodedColumn::Decimal { scale, values } => {
            assert_eq!(scale, 0, "legacy 帧帧内无 scale，落 0（schema 层权威）");
            assert_eq!(values, vec![Some(100i128), Some(101), Some(102)]);
        }
        other => panic!("expected Decimal, got {:?}", std::mem::discriminant(&other)),
    }

    // 新格式帧（batch-4c-2 后写侧产出）：同值 + scale=2 前置，zm 1B
    let mut g = frame_header(ENC_FORBP, 3, 0, PHYS_DEC128, 0);
    g.extend_from_slice(&base.to_le_bytes()[..16]);
    g.push(4);
    g.push(2); // scale
    g.extend_from_slice(&[0x10, 0x02]);
    g.extend_from_slice(&zone_empty());
    set_len(&mut g);
    let (cg, _) = ColumnFrame::parse(&g, 3).unwrap();
    match cg.decoded {
        DecodedColumn::Decimal { scale, values } => {
            assert_eq!(scale, 2, "新格式 scale 前置被读出");
            assert_eq!(values, vec![Some(100i128), Some(101), Some(102)]);
        }
        other => panic!("expected Decimal, got {:?}", std::mem::discriminant(&other)),
    }
}

#[test]
fn dec128_fixed_legacy_no_scale_and_new_scale() {
    // legacy fixed：width=16 + 值流（无 scale）+ zm 1B
    let mut f = frame_header(ENC_V4_FIXED, 2, 0, PHYS_DEC128, 0);
    f.push(16); // width
    f.extend_from_slice(&1234i128.to_le_bytes());
    f.extend_from_slice(&(-5678i128).to_le_bytes());
    f.extend_from_slice(&zone_empty());
    set_len(&mut f);
    let (cf, used) = ColumnFrame::parse(&f, 2).unwrap();
    assert_eq!(used, f.len());
    match cf.decoded {
        DecodedColumn::Decimal { scale, values } => {
            assert_eq!(scale, 0, "legacy 帧帧内无 scale，落 0");
            assert_eq!(values, vec![Some(1234i128), Some(-5678)]);
        }
        other => panic!("expected Decimal, got {:?}", std::mem::discriminant(&other)),
    }

    // 新格式 fixed：width=16 + scale=3 + 值流 + zm 41B（覆盖 has_stats 路径）
    let mut g = frame_header(ENC_V4_FIXED, 2, 0, PHYS_DEC128, 0);
    g.push(16);
    g.push(3); // scale
    g.extend_from_slice(&1234i128.to_le_bytes());
    g.extend_from_slice(&(-5678i128).to_le_bytes());
    // zm 41B：flag(has_stats=1) + 40B 统计体（占位）
    g.push(1);
    g.extend_from_slice(&[0u8; 40]);
    set_len(&mut g);
    let (cg, _) = ColumnFrame::parse(&g, 2).unwrap();
    match cg.decoded {
        DecodedColumn::Decimal { scale, values } => {
            assert_eq!(scale, 3, "新格式 scale 前置被读出（zm 41B 路径）");
            assert_eq!(values, vec![Some(1234i128), Some(-5678)]);
        }
        other => panic!("expected Decimal, got {:?}", std::mem::discriminant(&other)),
    }

    // 双解释均不合法 → 响亮报错（帧损坏防护）
    let mut h = frame_header(ENC_V4_FIXED, 2, 0, PHYS_DEC128, 0);
    h.push(16);
    h.extend_from_slice(&1234i128.to_le_bytes());
    h.extend_from_slice(&(-5678i128).to_le_bytes());
    h.extend_from_slice(&[0x07, 0x09]); // 尾段 2B：旧解释 zm=2 非法；新解释
    // zm=1 合法但 scale=值流首字节 0xD2=210 > 38 也非法——两路均封死，必须响亮报错
    set_len(&mut h);
    let err = ColumnFrame::parse(&h, 2).unwrap_err();
    assert!(matches!(err, PaxError::FormatViolation(_)), "got: {err:?}");
}
