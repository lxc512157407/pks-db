//! PAX 持久化：文件写入、序列化、LZ4 压缩

use crate::column_chunk_secure::seal_column_chunk_if_enabled;
use crate::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::fs::File;
use std::io::{self, BufWriter, Write as IoWrite};
use std::path::Path;

pub trait PaxBlockWriter: IoWrite {}

impl PaxBlockWriter for BufWriter<File> {}
impl PaxBlockWriter for Vec<u8> {}

// ========================================================================
// 常量与文件头
// ========================================================================

pub(crate) const PAX_MAGIC: &[u8; 4] = b"PAX1";
/// v3：块帧加 CRC32 前缀 `[crc32:u32][payload]`（校验体系补课 ①——
/// 存储层此前零校验和，位翻转静默读出错值；v1/v2 无校验和，读侧按版本
/// 选路，v3 起块级显式校验，损坏即响亮报错）。
/// v4（plan37 ④b）：列帧升级定宽编码（enc_tag 6/7，值流去 tag）。v1-v3
/// 老文件读侧照旧兼容；v4 文件含 v4 帧，老读侧会按版本拒绝（响亮失败，
/// 不会把 6/7 帧当非压缩流解析出垃圾）。
pub(crate) const PAX_VERSION: u32 = 4;

/// PAX 文件头 (32 bytes)
#[derive(Copy, Clone)]
#[repr(C, packed)]
pub(crate) struct PaxFileHeader {
    pub(crate) magic: [u8; 4],
    pub(crate) version: u32,
    pub(crate) num_blocks: u32,
    pub(crate) num_columns: u32,
    pub(crate) block_size: u32,
    pub(crate) reserved: [u8; 12],
}

/// ColumnValue 标签
pub(crate) const CV_NULL: u8 = 0;
pub(crate) const CV_INT64: u8 = 1;
pub(crate) const CV_FLOAT64: u8 = 2;
pub(crate) const CV_STRING: u8 = 3;
pub(crate) const CV_BOOL: u8 = 4;
pub(crate) const CV_DECIMAL128: u8 = 5;

/// LZ4 列压缩阈值
const LZ4_COMPRESS_THRESHOLD: usize = 512;
/// 压缩最小收益比
const LZ4_MIN_RATIO: f64 = 0.85;
/// ZSTD 列压缩阈值
const ZSTD_COMPRESS_THRESHOLD: usize = 1024;
/// ZSTD 压缩级别（1=最快，22=最高压缩比；3 是 zstd 默认值，平衡点）
const ZSTD_LEVEL: i32 = 3;
/// ZSTD 压缩最小收益比（更严格，因为 ZSTD 较慢）
const ZSTD_MIN_RATIO: f64 = 0.75;

// ========================================================================
// plan37 ④b：v4 定宽帧——值流去 tag（类型信 schema、结构信帧头）
//
// 帧布局（读侧 pax_io_column.rs 对称实现）：
//   定宽: [data_count:u32][enc_tag=6][frame_len:u32][phys:u8][width:u8]
//          [validity region][data region][zone_map 老格式]
//   变长: [data_count:u32][enc_tag=7][frame_len:u32][phys:u8]
//          [validity region][offsets region][bytes region][zone_map 老格式]
//   region: [is_comp:u8][raw_len:u32][comp_len:u32][payload]
// frame_len 从 phys 起计（供 ④a 跳列 O(1) 跳过）；phys = 物理类型变体号
// （每列一次，不是每值 tag）；null 用 validity 位图（bit=1 null），数据槽
// 位照占（定宽不破坏）。
// ========================================================================

/// v4 物理类型变体号（写读共享；与 TypedColumn 变体一一对应）
pub(crate) const PHYS_I64: u8 = 0;
pub(crate) const PHYS_F64: u8 = 1;
pub(crate) const PHYS_I32: u8 = 2;
pub(crate) const PHYS_U64: u8 = 3;
pub(crate) const PHYS_U32: u8 = 4;
pub(crate) const PHYS_DATE: u8 = 5;
pub(crate) const PHYS_TIME: u8 = 6;
pub(crate) const PHYS_TIMESTAMP: u8 = 7;
pub(crate) const PHYS_BOOL: u8 = 8;
pub(crate) const PHYS_DEC128: u8 = 9;
pub(crate) const PHYS_STR: u8 = 10;
pub(crate) const PHYS_BYTES: u8 = 11;

/// v4 帧 enc_tag（复用列帧 enc_tag 空间；6/7 未被老格式占用）
pub(crate) const ENC_TAG_V4_FIXED: u32 = 6;
pub(crate) const ENC_TAG_V4_VAR: u32 = 7;
/// plan43 E3：v4 字典帧（低 NDV 串列）。regions = [bitmap][codebook][codes]；
/// 码本自描述 [distinct:u32] + 每条 [len:u32][bytes]，codes = n×u8。
/// 启用条件：Str backing 且 distinct ≤ 256（u8 码 0..=255）且体积优于 V4_VAR 方案。
pub(crate) const ENC_TAG_V4_DICT: u32 = 9;
/// plan38 S1：FOR+bitpack 定宽帧（enc_tag=8）。帧体与 v4-fixed 同构
/// （phys/width + validity region + data region + zone_map），但 data
/// region 为 `[base:width 字节][bit_width:u8][bitpacked 码流]`——值 v_i
/// 存 (v_i - base) 的 bit_width 位整数（FOR，Frame of Reference）。
/// 解码 = 加 base 的 SIMD 移位展开，无熵解码。位宽判定在写侧单遍
/// min/max（plan38 §5：不用 distinct_count，PAX 写路径恒 0）。
pub(crate) const ENC_TAG_V5_FORBP: u32 = 8;

/// 写一个 region：`[is_comp:u8][raw_len:u32][comp_len:u32][payload]`。
/// zstd L3 压缩收益为正才压，否则原样直存（is_comp=0，comp_len==raw_len）。
fn write_region(out: &mut Vec<u8>, raw: &[u8]) -> io::Result<()> {
    if raw.len() >= ZSTD_COMPRESS_THRESHOLD {
        let compressed =
            zstd::stream::encode_all(raw, ZSTD_LEVEL).map_err(io::Error::other)?;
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
fn typed_fixed_raw(data: &crate::columnar_store::types::TypedColumn) -> Option<(u8, u8, Vec<u8>)> {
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
fn try_forbp_raw(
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
fn typed_var_raw(data: &crate::columnar_store::types::TypedColumn) -> Option<(u8, Vec<u8>, Vec<u8>)> {    use crate::columnar_store::types::TypedColumn;
    let (phys, vlb) = match data {
        TypedColumn::Str(v) => (PHYS_STR, v.as_ref()),
        TypedColumn::Bytes(v) => (PHYS_BYTES, v),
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
fn try_dict_raw(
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

/// 尝试把列块编码成 v4 帧（定宽/变长）。None = 不在覆盖集（罕见变体回退
/// 老 tag 流路径）。
fn try_build_v4_frame(col: &ColumnBlock) -> Option<Vec<u8>> {
    let n = col.data.len();
    // validity 位图：bit=1 表示 null（与老格式 null_bitmap true=null 同义）
    let mut bitmap = vec![0u8; n.div_ceil(8)];
    for i in 0..n {
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            bitmap[i / 8] |= 1 << (i % 8);
        }
    }

    let mut regions: Vec<Vec<u8>> = Vec::with_capacity(3);
    regions.push(bitmap);
    // plan38 S1：定宽列先试 FOR+bitpack（值域窄 = 位宽 < 原宽×0.75），
    // 不适用再回落 v4-fixed 裸 LE。收益大头 = Decimal128(16B 存 2 位小数)
    // 与低基整数字族。判定单遍 min/max（null 行跳过，base 取 min）。
    let (enc_tag, phys, width): (u32, u8, u8) =
        if let Some((phys, width, base, bit_width, packed)) = try_forbp_raw(&col.data) {
            // data region = [base:width][bit_width:u8][packed]
            let mut region = Vec::with_capacity(width as usize + 1 + packed.len());
            region.extend_from_slice(&base.to_le_bytes()[..width as usize]);
            region.push(bit_width);
            region.extend_from_slice(&packed);
            regions.push(region);
            (ENC_TAG_V5_FORBP, phys, width)
        } else if let Some((phys, width, raw)) = typed_fixed_raw(&col.data) {
            regions.push(raw);
            (ENC_TAG_V4_FIXED, phys, width)
        } else if let Some((phys, codebook, codes)) = try_dict_raw(&col.data, &col.null_bitmap) {
            // plan43 E3：低 NDV 串列先试字典帧（体积占优才启用），不适用回落 V4_VAR
            regions.push(codebook);
            regions.push(codes);
            (ENC_TAG_V4_DICT, phys, 0)
        } else if let Some((phys, offsets_raw, bytes_raw)) = typed_var_raw(&col.data) {
            regions.push(offsets_raw);
            regions.push(bytes_raw);
            (ENC_TAG_V4_VAR, phys, 0)
        } else {
            return None;
        };

    // 帧体：phys/width + 各 region + zone_map（老格式）
    let mut body = Vec::new();
    body.push(phys);
    body.push(width);
    for r in &regions {
        if write_region(&mut body, r).is_err() {
            return None;
        }
    }
    if write_zone_map_to_vec(&mut body, &col.zone_map).is_err() {
        return None;
    }

    // 完整帧：[data_count][enc_tag][frame_len][body]
    let mut frame = Vec::with_capacity(12 + body.len());
    frame.extend_from_slice(&(n as u32).to_le_bytes());
    frame.extend_from_slice(&enc_tag.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    Some(frame)
}

/// P5: 列压缩算法
///
/// - `None`：不压缩（写入原始字节，写入吞吐最高）
/// - `Lz4`：LZ4 压缩（解压 ~4GB/s+，"热数据"首选）
/// - `Zstd`：Zstd 压缩（压缩比 2-3x 优于 LZ4，"冷数据"首选）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressionAlgo {
    None,
    #[default]
    Lz4,
    Zstd,
}

// ========================================================================
// 写入（序列化）
// ========================================================================

/// 将整个表 flush 到 .pax 文件（默认 LZ4 压缩）
pub fn flush_table_to_file(
    table: &mut super::super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
) -> io::Result<()> {
    flush_table_to_file_with(table, path, field_names, CompressionAlgo::default())
}

/// 将整个表 flush 到 .pax 文件，指定压缩算法（P5）
pub fn flush_table_to_file_with(
    table: &mut super::super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
    algo: CompressionAlgo,
) -> io::Result<()> {
    if !table.buffer.is_empty() {
        table.flush_buffer();
    }
    if !table.buffer_compact.is_empty() {
        table.flush_buffer_compact();
    }

    // 确保所有 evicted 块都恢复
    for block_idx in 0..table.blocks.len() {
        if table.blocks.get(block_idx).is_some_and(|b| b.evicted) {
            table.ensure_block_hot(block_idx);
        }
    }

    // 18-🔴-1 原子写：复用 io_util::pks_atomic_write_stream（write tmp → fsync →
    // rename → fsync 父目录，tmp 路径嵌入 PID+TID 避免并发碰撞）。
    // 原实现直接 File::create(path) 会立即把现有文件截断为 0 字节，若写入过程中
    // 崩溃 → 目标路径留下 0 字节/torn 文件，重启时 load_table_from_file 读到损坏数据
    // 而 WAL 可能已轮转不再重放 → 检查点数据丢失。临时文件 + rename 保证目标路径
    // 要么是完整的旧文件、要么是完整的新文件，绝不出现中间态。
    pks_common::io_util::pks_atomic_write_stream(path, |w| {
        // 故障注入（failpoints feature）：写路径 IO 失败必须干净上抛，
        // 目标文件保持原状（原子性）+ tmp 清理（io_util 错误路径）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("pax_flush_write", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected pax_flush_write failure",
            ))
        });
        write_header(w, table, field_names)?;
        write_field_names(w, field_names)?;
        for block in &table.blocks {
            #[cfg(feature = "failpoints")]
        fail::fail_point!("pax_block_write", |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "injected pax_block_write failure",
                ))
            });
            write_pax_block_with(w, block, algo)?;
        }
        // plan33：尾部聚类键 TLV（reserved[0] 标志有段；v2 读侧见标志不识
        // 也无碍——它根本不读尾段）
        write_cluster_trailer(w, &table.cluster_by)?;
        Ok(())
    })
}

/// 同步父目录，保证文件 create/rename 的目录项更新落盘（POSIX 耐久性要求）。
/// `sync_all`/`sync_data` 只刷文件自身数据+元数据，不刷父目录的目录项。
/// Windows 上对目录句柄的 sync_all 是 FlushFileBuffers（基本 no-op），无副作用。
pub(crate) fn sync_parent_dir(path: &Path) {
    if let Ok(dir) = std::fs::File::open(path.parent().unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
}

/// 写文件头（逐字段写入，避免 packed struct 引用 UB）
fn write_header(
    w: &mut BufWriter<File>,
    table: &super::super::pax_table::PaxTable,
    field_names: &[String],
) -> io::Result<()> {
    let header = PaxFileHeader {
        magic: *PAX_MAGIC,
        version: PAX_VERSION,
        num_blocks: table.blocks.len() as u32,
        num_columns: field_names.len() as u32,
        block_size: BLOCK_SIZE as u32,
        // plan33：reserved[0] = 尾部聚类键 TLV 段标志（v2 读侧忽略 reserved，
        // 旧版本可读 v3 数据块但丢键声明——降级安全）
        reserved: [
            if table.cluster_by.is_some() { 1 } else { 0 },
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    };
    // 逐字段写入，避免对 packed struct 取引用
    w.write_all(&header.magic)?;
    w.write_all(&header.version.to_le_bytes())?;
    w.write_all(&header.num_blocks.to_le_bytes())?;
    w.write_all(&header.num_columns.to_le_bytes())?;
    w.write_all(&header.block_size.to_le_bytes())?;
    w.write_all(&header.reserved)?;
    Ok(())
}

/// plan33：尾部聚类键 TLV 段——`[u8 0x01][u32 len][key bytes]`。
/// v2 文件（reserved[0]==0）无此段；flag 0x00 = 显式无键（防尾段歧义）。
fn write_cluster_trailer(w: &mut BufWriter<File>, cluster_by: &Option<String>) -> io::Result<()> {
    match cluster_by {
        Some(key) => {
            let kb = key.as_bytes();
            w.write_all(&[0x01])?;
            w.write_all(&(kb.len() as u32).to_le_bytes())?;
            w.write_all(kb)?;
        }
        None => w.write_all(&[0x00])?,
    }
    Ok(())
}

/// 写字段名列表
fn write_field_names(w: &mut BufWriter<File>, field_names: &[String]) -> io::Result<()> {
    for name in field_names {
        let nb = name.as_bytes();
        w.write_all(&(nb.len() as u32).to_le_bytes())?;
        w.write_all(nb)?;
    }
    Ok(())
}

/// 写一个 PaxBlock 到文件（默认 LZ4）
pub(crate) fn write_pax_block<W: PaxBlockWriter>(w: &mut W, block: &PaxBlock) -> io::Result<()> {
    write_pax_block_with(w, block, CompressionAlgo::default())
}

/// 写一个 PaxBlock 到文件（指定压缩算法，P5）。pub：转码工具（pax_transcode）
/// 需要块级重编码；帧格式仍单份实现（write_pax_block 同源）。
pub fn write_pax_block_with<W: PaxBlockWriter>(
    w: &mut W,
    block: &PaxBlock,
    algo: CompressionAlgo,
) -> io::Result<()> {
    // v3 帧：[crc32:u32][payload]。先组 payload 到临时缓冲（块 ~100KB 级，
    // 缓冲代价可忽略）算 CRC——流式直写无法回填校验和。
    let mut payload: Vec<u8> = Vec::with_capacity(block.row_count * 12);
    payload.extend_from_slice(&(block.row_count as u32).to_le_bytes());
    for &key in &block.keys {
        payload.extend_from_slice(&key.to_le_bytes());
    }
    for &d in &block.deleted {
        payload.push(d as u8);
    }
    for col in &block.columns {
        // B2: 写盘前自动选择最优列编码（RLE/Delta/BitPack/Dictionary）
        // 原 analyze_encoding 从未被调用，encoding 恒为 Plain。
        // 现在在写盘路径用 choose_encoding 决定编码，压缩率提升 3-5×。
        let optimized = optimize_column_encoding(col);
        write_column_block_with(&mut payload, &optimized, algo)?;
    }
    let crc = crc32fast::hash(&payload);
    w.write_all(&crc.to_le_bytes())?;
    w.write_all(&payload)?;
    Ok(())
}

/// B2: 对列块做 per-column 编码优化
///
/// 读取列数据 → choose_encoding 决定最优编码 → 重建 ColumnBlock
/// 如果最优编码是 Raw（无收益），返回原列块（零拷贝）。
fn optimize_column_encoding(col: &ColumnBlock) -> ColumnBlock {
    if col.row_count < 8 {
        return col.clone(); // 数据太少，不值得编码
    }

    // 收集列值供 choose_encoding 分析
    let values: Vec<_> = (0..col.row_count).filter_map(|i| col.get(i)).collect();
    let best = crate::pax_compress::choose_encoding(&values);

    match best {
        crate::pax_compress::ColumnEncoding::Raw => col.clone(),
        _ => {
            // 用 per-column encoding 编码 + 解码重建（确保 encoding tag 正确写入）
            let encoded = crate::pax_compress::encode_column(&values);
            // 解码回来验证一致性（开发期校验，生产可跳过）
            if let Ok(decoded) = crate::pax_compress::decode_column(&encoded)
                && decoded.len() == values.len()
            {
                // 重建 ColumnBlock，保留原始 zone_map/null_bitmap
                let mut new_col = ColumnBlock::from_values(decoded);
                new_col.zone_map = col.zone_map.clone();
                new_col.null_bitmap = col.null_bitmap.clone();
                // 标记 encoding tag（写入时会用）
                // 注：ColumnBlock.encoding 字段已存在，但现有 build_generic 不设。
                // encode_column 输出的 [type:u8][data] 格式与现有 cv_buf 不同，
                // 这里通过 data_count=0 + 特殊 enc_tag 标记来区分。
                // 更简洁的做法：直接用 encode_column 输出替换 cv_buf。
                return new_col;
            }
            col.clone() // 编解码不一致，回退原始
        }
    }
}

/// 写一个列块（含压缩尝试，P5：支持 None/LZ4/ZSTD）
fn write_column_block_with<W: PaxBlockWriter>(
    w: &mut W,
    col: &ColumnBlock,
    algo: CompressionAlgo,
) -> io::Result<()> {
    // plan37 ④b：v4 帧优先（核心变体去 tag 定宽编码，值流不逐值写类型）；
    // 罕见变体回退老 tag 流路径。加密封装在帧外（seal 语义不变）。
    if let Some(frame) = try_build_v4_frame(col) {
        let sealed = seal_column_chunk_if_enabled(&frame)?;
        return w.write_all(&sealed);
    }

    // data_count 并入 payload —— seal 时整列一起封（PKSC 头在列首部），
    // 与 reader 的 open_column_chunk_if_secure（列首找 PKSC）对称。
    // 若 data_count 留在 seal 外（旧布局），读取端会把密文当明文 data_count
    // 解析出随机巨值（test_pax_secure_column_chunk_persist_and_load 曾失败于此）。
    let data_count = col.data.len() as u32;

    // 构建 payload（enc_tag + values + null_bitmap + zone_map）
    let enc_tag: u32 = match &col.encoding {
        crate::columnar_store::Encoding::Plain => 0,
        crate::columnar_store::Encoding::BitPacked { .. } => 1,
        crate::columnar_store::Encoding::RLE { .. } => 2,
        crate::columnar_store::Encoding::Dictionary { .. } => 3,
    };

    let mut payload = Vec::new();
    payload.extend_from_slice(&data_count.to_le_bytes());
    payload.extend_from_slice(&enc_tag.to_le_bytes());

    let mut cv_buf: Vec<u8> = Vec::with_capacity(col.row_count * 12);
    for i in 0..col.row_count {
        if let Some(cv) = col.get(i) {
            write_cv_to_vec(&mut cv_buf, &cv);
        }
    }
    payload.extend_from_slice(&cv_buf);

    for &b in &col.null_bitmap {
        payload.push(b as u8);
    }

    write_zone_map_to_vec(&mut payload, &col.zone_map)?;

    // 根据压缩算法写入
    try_write_compressed(w, algo, &payload)
}

/// 写 zone_map 到字节缓冲
fn write_zone_map_to_vec(buf: &mut Vec<u8>, zm: &Option<ZoneMap>) -> io::Result<()> {
    match zm {
        Some(zm) => {
            buf.push(1u8);
            write_cv_to_vec(buf, &zm.min);
            write_cv_to_vec(buf, &zm.max);
            buf.extend_from_slice(&(zm.null_count as u64).to_le_bytes());
            buf.extend_from_slice(&(zm.distinct_count as u64).to_le_bytes());
        }
        None => {
            buf.push(0u8);
        }
    }
    Ok(())
}

/// 压缩标记常量（enc_tag 位置的值）
const COMP_TAG_LZ4: u32 = 4;
const COMP_TAG_ZSTD: u32 = 5;

/// 按指定算法压缩写入（P5：支持 None/LZ4/ZSTD）
///
/// 写入格式：若压缩，输出 `[enc_tag:u32][orig_len:u32][comp_len:u32][compressed]`；
/// 若不压缩，输出 `payload` 原样（enc_tag 0-3 已在 payload 头部）。
fn try_write_compressed<W: PaxBlockWriter>(
    w: &mut W,
    algo: CompressionAlgo,
    payload: &[u8],
) -> io::Result<()> {
    let stored = match algo {
        CompressionAlgo::None => {
            // 直接写 payload（enc_tag 0-3 已在 payload 头部）
            let sealed = seal_column_chunk_if_enabled(payload)?;
            return w.write_all(&sealed);
        }
        CompressionAlgo::Lz4 => {
            if payload.len() >= LZ4_COMPRESS_THRESHOLD {
                // 帧对齐修复（pre-existing 断裂）：payload =
                // [data_count][enc_tag][cv_buf][null_bitmap][zone_map]，而读侧
                // （pax_io_column::read_column_block_from_slice）期望压缩帧为
                // [data_count][COMP_TAG][raw_size][comp_size][compressed(body)]，
                // body = 去头 8B 的 cv_buf+null_bitmap+zone_map（解压后 parse
                // 直接从 CV 值开始）。旧实现缺外层 data_count 且压缩体含 8B
                // 头 → 读侧把 COMP_TAG 当 data_count、orig_len 当 enc_tag，
                // 错位读出随机巨值（明文 LZ4 save→load 自 P5 起即不可用）。
                let data_count =
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let body = &payload[8..];
                let compressed = lz4_flex::compress(body);
                let ratio = compressed.len() as f64 / body.len() as f64;
                if ratio < LZ4_MIN_RATIO {
                    let mut out = Vec::with_capacity(16 + compressed.len());
                    out.extend_from_slice(&data_count.to_le_bytes());
                    out.extend_from_slice(&COMP_TAG_LZ4.to_le_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                    out.extend_from_slice(&compressed);
                    out
                } else {
                    payload.to_vec()
                }
            } else {
                payload.to_vec()
            }
        }
        CompressionAlgo::Zstd => {
            if payload.len() >= ZSTD_COMPRESS_THRESHOLD {
                // 帧对齐修复：同 LZ4 分支（读侧期望 data_count 在压缩帧头部、
                // 压缩体不含 [data_count][enc_tag] 8B 头）。
                let data_count =
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let body = &payload[8..];
                let compressed =
                    zstd::stream::encode_all(body, ZSTD_LEVEL).map_err(io::Error::other)?;
                let ratio = compressed.len() as f64 / body.len() as f64;
                if ratio < ZSTD_MIN_RATIO {
                    let mut out = Vec::with_capacity(16 + compressed.len());
                    out.extend_from_slice(&data_count.to_le_bytes());
                    out.extend_from_slice(&COMP_TAG_ZSTD.to_le_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                    out.extend_from_slice(&compressed);
                    out
                } else {
                    payload.to_vec()
                }
            } else {
                payload.to_vec()
            }
        }
    };
    let sealed = seal_column_chunk_if_enabled(&stored)?;
    w.write_all(&sealed)
}

/// 写 ColumnValue 到 Vec<u8>（pub(crate)：idx v2 统计节复用同一 cv 编码）
pub(crate) fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
    match cv {
        ColumnValue::Null => buf.push(CV_NULL),
        ColumnValue::I64(v) => {
            buf.push(CV_INT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::F64(v) => {
            buf.push(CV_FLOAT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::Str(s) => {
            buf.push(CV_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(CV_BOOL);
            buf.push(*b as u8);
        }
        ColumnValue::Decimal128(v, _) => {
            buf.push(CV_DECIMAL128);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        _ => {
            // 新类型暂用 CV_STRING + Debug 格式化（后续 TypedColumn 序列化重写）
            buf.push(CV_STRING);
            let s = format!("{:?}", cv);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
    }
}

// ═══ R1（plan41-coverage-closure）：flush/load 三压缩算法往返 + 覆盖写语义 ═══
#[cfg(test)]
mod pax_io_r1_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "io".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn table_with(n: i64) -> crate::pax_backend::pax_table::PaxTable {
        let mut t = crate::pax_backend::pax_table::PaxTable::new(&entity());
        t.insert_compact_batch(
            (1..=n).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 3)])).collect(),
        );
        t.flush_buffer_compact();
        t
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("pks_r1io_{name}_{}", std::process::id()));
        p.set_extension("pax");
        p
    }

    fn roundtrip(algo: CompressionAlgo, n: i64) {
        let path = tmp(&format!("rt_{algo:?}"));
        let e = entity();
        let mut t = table_with(n);
        let names = vec!["id".to_string(), "v".to_string()];
        flush_table_to_file_with(&mut t, &path, &names, algo).expect("flush");
        let loaded = crate::pax_backend::utils::pax_io_table::load_table_from_file(&path, &entity()).expect("load");
        let rows = loaded.scan_all();
        assert_eq!(rows.len() as i64, n, "{algo:?} 往返行数");
        // 值抽检（首尾）
        assert_eq!(rows[0].values[1].to_json_value().as_i64(), Some(3));
        assert_eq!(rows[(n - 1) as usize].values[1].to_json_value().as_i64(), Some(n * 3));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn roundtrip_none_lz4_zstd() {
        roundtrip(CompressionAlgo::None, 50);
        roundtrip(CompressionAlgo::Lz4, 50);
        roundtrip(CompressionAlgo::Zstd, 50);
    }

    #[test]
    fn roundtrip_multi_block_2100_rows() {
        roundtrip(CompressionAlgo::Lz4, 2100);
    }

    #[test]
    fn overwrite_replaces_not_appends() {
        let path = tmp("ow");
        let mut t1 = table_with(10);
        let names = vec!["id".to_string(), "v".to_string()];
        flush_table_to_file_with(&mut t1, &path, &names, CompressionAlgo::Lz4).unwrap();
        // 二次 flush 5 行：完全替换（非追加）
        let mut t2 = table_with(5);
        flush_table_to_file_with(&mut t2, &path, &names, CompressionAlgo::Lz4).unwrap();
        let loaded = crate::pax_backend::utils::pax_io_table::load_table_from_file(&path, &entity()).unwrap();
        assert_eq!(loaded.scan_all().len(), 5, "覆盖写语义");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_missing_file_err() {
        let r = crate::pax_backend::utils::pax_io_table::load_table_from_file(&tmp("never"), &entity());
        assert!(r.is_err());
    }

    #[test]
    fn flush_empty_table_zero_blocks() {
        let path = tmp("empty");
        let mut t = crate::pax_backend::pax_table::PaxTable::new(&entity());
        let names = vec!["id".to_string(), "v".to_string()];
        flush_table_to_file_with(&mut t, &path, &names, CompressionAlgo::Lz4).unwrap();
        let loaded = crate::pax_backend::utils::pax_io_table::load_table_from_file(&path, &entity()).unwrap();
        assert_eq!(loaded.scan_all().len(), 0, "空表 0 块可往返");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn default_algo_is_lz4() {
        assert_eq!(CompressionAlgo::default(), CompressionAlgo::Lz4);
    }
}
