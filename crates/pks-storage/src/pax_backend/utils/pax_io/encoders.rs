//! v4 列编码器（自 pax_io/mod.rs 1:1 下沉）：fixed/forbp/var/dict 四族 raw 编码。

//! PAX 持久化：文件写入、序列化、LZ4 压缩

use super::consts::{ZSTD_COMPRESS_THRESHOLD, ZSTD_LEVEL};
use crate::column_chunk_secure::seal_column_chunk_if_enabled;
use crate::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
pub(crate) use pks_format::constants::{
    PHYS_BOOL, PHYS_BYTES, PHYS_DATE, PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I4, PHYS_I8, PHYS_I16,
    PHYS_I32, PHYS_I64, PHYS_IPV4, PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR,
    PHYS_TIME, PHYS_TIMESTAMP, PHYS_U8, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_UUID,
};
use std::fs::File;
use std::io::{self, BufWriter, Write as IoWrite};
use std::path::Path;

/// 写一个 region：`[is_comp:u8][raw_len:u32][comp_len:u32][payload]`。
/// zstd L3 压缩收益为正才压，否则原样直存（is_comp=0，comp_len==raw_len）。
fn write_region(out: &mut Vec<u8>, raw: &[u8]) -> io::Result<()> {
    if raw.len() >= ZSTD_COMPRESS_THRESHOLD {
        let compressed = zstd::stream::encode_all(raw, ZSTD_LEVEL).map_err(io::Error::other)?;
        if compressed.len() < raw.len() {
            out.push(1u8);
            out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
            out.extend_from_slice(&compressed);
            return Ok(());
        }
    }
    out.push(0u8);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(raw);
    Ok(())
}

/// 定宽变体 → (phys, width, 裸 LE 字节数组)；None = 不在 v4 覆盖集。
pub(crate) fn typed_fixed_raw(
    data: &crate::columnar_store::types::TypedColumn,
) -> Option<(u8, u8, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    let raw: Vec<u8> = match data {
        TypedColumn::I64(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::F64(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::I32(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::U64(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::U32(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::Date(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::Time(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::Timestamp(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::Bool(v) => v.iter().map(|b| *b as u8).collect(),
        TypedColumn::Decimal128(v, _) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        // ── Phase A-2 扩容：13 回退变体入帧（plan46 附录 C PHYS 12-24）──
        // I4 半字节解包为 i8 流落盘（每值 1B，宽于内存 nibble 布局——盘格式
        // 统一 1B 值流，读侧重打包回 I4Buffer；-8..7 值域恒合法）。
        TypedColumn::I4(i4) => {
            let n = i4.len();
            let buf = i4.buf();
            (0..n)
                .map(|i| {
                    let packed = buf[i / 2];
                    let nibble = if i % 2 == 0 {
                        (packed >> 4) & 0x0F
                    } else {
                        packed & 0x0F
                    };
                    // 半字节有符号扩展（与 TypedColumn::get 同语义）
                    if nibble >= 8 {
                        (nibble as i8) - 16
                    } else {
                        nibble as i8
                    }
                })
                .flat_map(|x| x.to_le_bytes())
                .collect()
        }
        TypedColumn::I8(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::I16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::U8(v) => v.clone(),
        TypedColumn::U16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::F32(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::Uuid(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::IPv4(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::IPv6(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        TypedColumn::MacAddr(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        // Point/Rect：f64 平铺（[f64;2] → 16B、[f64;4] → 32B，plan46 附录 C）
        TypedColumn::Point(v) => v
            .iter()
            .flat_map(|p| p.iter().flat_map(|x| x.to_le_bytes()))
            .collect(),
        TypedColumn::Rect(v) => v
            .iter()
            .flat_map(|r| r.iter().flat_map(|x| x.to_le_bytes()))
            .collect(),
        // Json 是变长（走 typed_var_raw），Str/Bytes 同理
        _ => return None,
    };
    let (phys, width): (u8, u8) = match data {
        TypedColumn::I64(_) => (PHYS_I64, 8),
        TypedColumn::F64(_) => (PHYS_F64, 8),
        TypedColumn::I32(_) => (PHYS_I32, 4),
        TypedColumn::U64(_) => (PHYS_U64, 8),
        TypedColumn::U32(_) => (PHYS_U32, 4),
        TypedColumn::Date(_) => (PHYS_DATE, 4),
        TypedColumn::Time(_) => (PHYS_TIME, 8),
        TypedColumn::Timestamp(_) => (PHYS_TIMESTAMP, 8),
        TypedColumn::Bool(_) => (PHYS_BOOL, 1),
        TypedColumn::Decimal128(_, _) => (PHYS_DEC128, 16),
        TypedColumn::I4(_) => (PHYS_I4, 1),
        TypedColumn::I8(_) => (PHYS_I8, 1),
        TypedColumn::I16(_) => (PHYS_I16, 2),
        TypedColumn::U8(_) => (PHYS_U8, 1),
        TypedColumn::U16(_) => (PHYS_U16, 2),
        TypedColumn::F32(_) => (PHYS_F32, 4),
        TypedColumn::Uuid(_) => (PHYS_UUID, 16),
        TypedColumn::IPv4(_) => (PHYS_IPV4, 4),
        TypedColumn::IPv6(_) => (PHYS_IPV6, 16),
        TypedColumn::MacAddr(_) => (PHYS_MAC, 8),
        TypedColumn::Point(_) => (PHYS_POINT, 16),
        TypedColumn::Rect(_) => (PHYS_RECT, 32),
        _ => unreachable!(),
    };
    Some((phys, width, raw))
}

/// plan38 S1：定宽列 FOR+bitpack 编码。
///
/// 返回 `(phys, width, base, bit_width, packed)`；None = 不适用（非定宽 /
/// 值域不够窄 / 全 null）。适用判定：非 null 值的 (max-min) 恰好需要的位数
/// < 原宽×8×0.75——TPC-H Decimal(15,2) 实际值域（如 l_discount 0~10 的
/// unscaled 0~1000）位宽 4~20bit，16B→≤3B，是 Q1 解压成本 84% 的大头。
///
/// - null 行的差值写 0（validity 位图已标记，解码侧 null 位置值无意义——
///   与 v4-fixed 裸路径"null 行原宽占位"同语义）；
/// - bit_width == 0 是合法态（全同值列），packed 为空；
/// - 位宽 >56 不适用（u64 车道装不下），回落 v4-fixed。
///
/// FOR+bitpack 探测内核：宽度探测 + 差值编码 + null 位图装配的穷举分支。
#[allow(clippy::cognitive_complexity)]
pub(crate) fn try_forbp_raw(
    data: &crate::columnar_store::types::TypedColumn,
) -> Option<(u8, u8, u128, u8, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;

    // 统一抽成 (i128 有符号值, u128 位模式) 双流：位模式用于编码算术，
    // 有符号值用于值域判定——跨零有符号列（如 i32 的 -50..49）的位模式
    // 重解释会让 min/max 出现在 u128 域的两端（负数补码巨大），无符号
    // span 判定必失真；有符号域判定 + u128 wrapping 编码在 mod 2^width
    // 补码算术下严格等价（写 d = bits(v) - bits(base) mod 2^128，读侧
    // base + d 还原位模式，负数补码自然恢复）。
    // F64 除外——位模式无 FOR 语义，不参与。
    let (phys, width, signed, vals): (u8, u8, Vec<i128>, Vec<u128>) = match data {
        TypedColumn::I64(v) => (
            PHYS_I64,
            8,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as i128 as u128).collect(),
        ),
        TypedColumn::I32(v) => (
            PHYS_I32,
            4,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as i128 as u128).collect(),
        ),
        TypedColumn::U64(v) => (
            PHYS_U64,
            8,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as u128).collect(),
        ),
        TypedColumn::U32(v) => (
            PHYS_U32,
            4,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as u128).collect(),
        ),
        TypedColumn::Date(v) => (
            PHYS_DATE,
            4,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as i128 as u128).collect(),
        ),
        TypedColumn::Time(v) => (
            PHYS_TIME,
            8,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as i128 as u128).collect(),
        ),
        TypedColumn::Timestamp(v) => (
            PHYS_TIMESTAMP,
            8,
            v.iter().map(|&x| x as i128).collect(),
            v.iter().map(|&x| x as i128 as u128).collect(),
        ),
        TypedColumn::Decimal128(v, _) => (
            PHYS_DEC128,
            16,
            v.iter().copied().collect(),
            v.iter().map(|&x| x as u128).collect(),
        ),
        // Bool/F64/变长：不参与（Bool 已 1B 无利可图；F64 位模式无 FOR 语义）
        _ => return None,
    };

    if vals.is_empty() {
        return None;
    }
    // 有符号域 min/max（跨零列判定不失真）
    let mut lo = i128::MAX;
    let mut hi = i128::MIN;
    for &v in &signed {
        if v < lo {
            lo = v;
        }
        if v > hi {
            hi = v;
        }
    }
    if lo == i128::MAX {
        return None; // 空——外层判 n==0 已挡，防御
    }
    // 有符号 span = hi - lo（i128 减法 hi≥lo 不下溢）→ 需要的位数
    let span = (hi - lo) as u128; // hi-lo ≥ 0，无损转 u128
    let bit_width = (128 - span.leading_zeros()) as u8; // span=0 → 0 位
    // base = lo 在**原宽域**（width 字节）内的位模式；差值也在原宽域内
    // 回绕计算（mod 2^(width*8)）——负数补码经此域收缩后是普通小无符号数
    // （如 i32 的 -50 → 2^32-50），d = (bits(v) - bits(base)) mod 2^32 与
    // 有符号差 mod 2^32 严格等价，读侧 (base + d) mod 2^32 还原位模式，
    // 再按符号变体截断回 i32/i64 时补码自然恢复。
    let width_mask: u128 = if width as usize * 8 >= 128 {
        u128::MAX
    } else {
        (1u128 << (width as u32 * 8)) - 1
    };
    let base = (lo as u128) & width_mask;
    // 适用门槛：位宽收益 <25% 免谈（含 base+bit_width 头部成本摊薄后要求更实的收益）
    if bit_width as f64 >= width as f64 * 8.0 * 0.75 {
        return None;
    }

    let total_bits = bit_width as usize * vals.len();
    let mut packed = vec![0u8; total_bits.div_ceil(8)];
    if bit_width > 0 {
        // 紧凑位打包：第 i 值占 bit [i*bw, (i+1)*bw)。u128 差值最高 56bit，
        // 逐值移位写入（写路径 O(n)，物化窗口可接受；读侧才是热路径，SIMD 展开）。
        // 末值的 shift+bw 可能越过缓冲尾（u64 车道 8 字节窗口溢出）——只写
        // 缓冲内字节（溢出位不属于任何值，本就该丢弃）。
        for (i, &v) in vals.iter().enumerate() {
            let d = (v & width_mask).wrapping_sub(base) & width_mask;
            // d 超过 bit_width 位 = 判定与编码不一致（数学上不可能：span 已限定）
            debug_assert!(bit_width == 0 || d >> bit_width == 0);
            let bit_off = i * bit_width as usize;
            let byte_off = bit_off / 8;
            let shift = bit_off % 8;
            // 安全：d < 2^bit_width ≤ 2^56，|d << shift| ≤ 2^63 < u64 装得下
            let chunk = (d as u64) << shift;
            let chunk_bytes = chunk.to_le_bytes();
            for (j, b) in chunk_bytes.iter().enumerate() {
                if byte_off + j < packed.len() {
                    packed[byte_off + j] |= *b;
                }
            }
        }
    }
    Some((phys, width, base, bit_width, packed))
}

/// 变长变体 → (phys, offsets 裸字节, bytes)；None = 不在 v4 覆盖集。
///
/// offsets 区为**相邻差分（delta）编码**（plan37 后续①）：单调递增的绝对
/// 偏移高字节变化频繁、zstd 压不动；差分值即串长（小值），高 3 字节恒 0，
/// 压缩率大幅提升（SF=50 lineitem 实测文件膨胀 1.58x 的主因就是 offsets 区）。
pub(crate) fn typed_var_raw(
    data: &crate::columnar_store::types::TypedColumn,
) -> Option<(u8, Vec<u8>, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    let (phys, vlb) = match data {
        TypedColumn::Str(v) => (PHYS_STR, v.as_ref()),
        TypedColumn::Bytes(v) => (PHYS_BYTES, v),
        // Phase A-2：Json 入变长车道（Arrow Binary 布局同 Str/Bytes）
        TypedColumn::Json(v) => (PHYS_JSON, v),
        _ => return None,
    };
    let offs = vlb.offsets();
    // 差分不变量：offs 单调不减（VarLenBuffer 构造保证），减法不下溢；
    // 首值原样写（恒 0），后续写相邻差。
    let mut offsets_raw = Vec::with_capacity(offs.len() * 4);
    offsets_raw.extend_from_slice(&offs[0].to_le_bytes());
    for i in 1..offs.len() {
        offsets_raw.extend_from_slice(&(offs[i] - offs[i - 1]).to_le_bytes());
    }
    Some((phys, offsets_raw, vlb.raw_bytes().to_vec()))
}

/// plan43 E3：低 NDV 串列字典化 → (phys, 码本 region, 码流 region)；None =
/// 不适用（非 Str / distinct>255 / 体积不占优——三者任一即回落 V4_VAR）。
///
/// 码本 region 布局：[distinct:u32][每条 [len:u32][bytes]]（首现序编号）；
/// 码流 = n×u8（null 行按 validity 屏蔽，码位填 0 占位）。null 行串值不进
/// 码本（写侧跳过），读侧不查表直接置 null——与 v4 族 validity 语义一致。
pub(crate) fn try_dict_raw(
    data: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(u8, Vec<u8>, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    use std::collections::HashMap;
    let vlb = match data {
        TypedColumn::Str(v) => v.as_ref(),
        _ => return None,
    };
    let n = vlb.len();
    let offs = vlb.offsets();
    let bytes = vlb.raw_bytes();

    // 单遍建码本：首现序编号（u8 上限 255 = 256 个 distinct）
    let mut dict: HashMap<Vec<u8>, u8> = HashMap::new();
    let mut codebook: Vec<Vec<u8>> = Vec::new();
    let mut codes = vec![0u8; n];
    for i in 0..n {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue; // null 行：码位保持 0 占位，读侧按 validity 置 null
        }
        let (s, e) = (offs[i] as usize, offs[i + 1] as usize);
        let val = &bytes[s..e];
        let next_code = codebook.len() as u16;
        let code = match dict.get(val) {
            Some(c) => *c,
            None => {
                if next_code > u8::MAX as u16 {
                    return None; // distinct 超 255：整列回落 V4_VAR（不做半字典）
                }
                dict.insert(val.to_vec(), next_code as u8);
                codebook.push(val.to_vec());
                next_code as u8
            }
        };
        codes[i] = code;
    }

    // 体积判定：字典方案（码本 + n 字节码流）须严格小于 V4_VAR 方案
    // （(n+1)×4 offsets + 全量 bytes）——否则字典化只费 CPU 不省体积。
    //
    // plan43 E3-2「极低基数回落」已证伪（2026-09-06 SF=10 A/B，勿重试）：
    // distinct≤4 回落 V4_VAR 后总量 +16.4%（1931→2248ms，Q18 +34%/Q17 +29%），
    // 且随扫描量单调回退——字典帧码流经 lz4 后极小，读侧 IO/解压节省 >
    // 逐行查表展开税，低基数字典帧是净收益。证伪记录：
    // benches/reports/tpch_compare_sf10_20260906.md 归因节补记。
    let dict_size = 4 + codebook.iter().map(|v| 4 + v.len()).sum::<usize>() + n;
    let var_size = (n + 1) * 4 + bytes.len();
    if dict_size >= var_size {
        return None;
    }

    let mut codebook_region = Vec::with_capacity(dict_size);
    codebook_region.extend_from_slice(&(codebook.len() as u32).to_le_bytes());
    for v in &codebook {
        codebook_region.extend_from_slice(&(v.len() as u32).to_le_bytes());
        codebook_region.extend_from_slice(v);
    }
    Some((PHYS_STR, codebook_region, codes))
}
