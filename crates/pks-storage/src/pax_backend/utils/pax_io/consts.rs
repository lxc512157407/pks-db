//! v4 常量与头（自 pax_io/mod.rs 1:1 下沉）：magic/version/CV tag/ENC tag/阈值。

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

// BATCH1-🔴-3（续）：LZ4_COMPRESS_THRESHOLD/LZ4_MIN_RATIO/ZSTD_MIN_RATIO 随
// try_write_compressed 删除（写侧 legacy 压缩帧无调用方）。ZSTD 两常量保留
// ——write_region（v4 帧 region 级压缩）仍在用。
/// ZSTD 列压缩阈值
pub(crate) const ZSTD_COMPRESS_THRESHOLD: usize = 1024;
/// ZSTD 压缩级别（1=最快，22=最高压缩比；3 是 zstd 默认值，平衡点）
pub(crate) const ZSTD_LEVEL: i32 = 3;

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

// v4 物理类型变体号：re-export 规范版（单一事实源 pks-format/src/constants.rs，
// 附录 C；编号一旦冻结不可复用）。BATCH-12 前此处是 25 个 const 手抄副本，
// 与规范版并行维护——两处值已逐一对齐（0-24 无漂移）后收敛；读侧
// pax_io_column.rs 的 PHYS_NESTED(25) 待 plan54 batch-4 落地时直接从规范版引。
pub(crate) use pks_format::constants::{
    PHYS_BOOL, PHYS_BYTES, PHYS_DATE, PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I16, PHYS_I32,
    PHYS_I4, PHYS_I64, PHYS_I8, PHYS_IPV4, PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT,
    PHYS_RECT, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_U8,
    PHYS_UUID,
};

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
