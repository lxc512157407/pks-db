//! PAX v5 编解码（pax_io_v5.rs 目录化 1:1 下沉）。

//! PAX v5 编解码（plan46 §4.1-4.3 冻结口径，batch-1 写侧）
//!
//! 与 v4 的布局差异（全部 plan46 冻结口径，值流编码层与 v4 同源复用）：
//! - 文件头 40B：`block_rows`/`block_bytes` 双阈值 + `seq` u64 + flags（v4 32B 单阈值无 seq）
//! - 块帧：+`block_len` 自描述跳块（`块尾 = 块首 + 4 + block_len`）；deleted 每行 1B → 位图 ⌈n/8⌉
//! - 列帧：公共头 11B（enc_tag u8 **前置** + flags）→ enc 特有 → validity 裸位图 → 数据裸 → zone_map 41B
//!   （v4：enc_tag u32 居中 + region `[is_comp][raw_len][comp_len][payload]` 封装 + zone_map cv 老格式）
//! - 聚类 TLV 尾段：v5 不写不读（v1.13 裁决——cluster_by 迁 EntityDef，plan46 §8.2.1 #2）
//!
//! 跨实现对拍：写出的 v5 由 crates/pks-format 参考读侧独立解析验证（spec 可执行契约）。

use crate::columnar_store::ColumnBlock;
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use pks_common::column_value::ColumnValue;
use pks_common::storage_backend::VarLenBuffer;
use std::io;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::pax_io::{
    PAX_MAGIC, PHYS_DATE, PHYS_I32, PHYS_I64, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw,
};
use super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::pax_io_read::read_keys_from_slice;

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

mod header;
pub use header::*;
mod xor;
pub use xor::*;
mod lanes;
pub use lanes::*;
mod encode;
mod encode_aux;
pub(crate) use encode::build_v5_frame;
pub use encode::*;
pub(crate) use encode_aux::*;
mod decode;
pub use decode::*;
const V5_LANE_COUNT: usize = 9;

/// PAX v5 版本号。
pub(crate) const PAX_VERSION_V5: u32 = 5;
/// v5 帧头字节数。
pub(crate) const HEADER_SIZE_V5: usize = 40;
/// 默认块字节预算。
pub const BLOCK_BYTES_DEFAULT: u32 = 8 * 1024 * 1024;
const ENC_V5_FIXED: u8 = 6;
const ENC_V5_VAR: u8 = 7;
const ENC_V5_FORBP: u8 = 8;
const ENC_V5_DICT: u8 = 9;
const ENC_V5_FLOAT_XOR: u8 = 10;
const ENC_V5_FSST: u8 = 11;
const ENC_V5_VECTOR: u8 = 12;
const ENC_V5_LIST: u8 = 13;
const ENC_V5_STRUCT: u8 = 14;
const PHYS_NESTED: u8 = 25;
const NESTED_MAX_DEPTH: u32 = 32;
const FLAG_HAS_IVF: u8 = 0x02;
const FLAG_HAS_VALIDITY: u8 = 0x01;
const FLAG_VAR_ZSTD: u8 = 0x04;

mod codec;
pub use codec::*;
// C-2 v5 块尾 GIN 节（2026-10-21）：posting 随块落盘 + 两条读路径共用解析
// （gin_tail.rs 内含 #[cfg(test)] 单测，随 mod 声明自动编译）
pub(crate) mod gin_tail;
pub(crate) use gin_tail::{append_gin_tail, parse_gin_tail};
#[cfg(test)]
mod float_xor_tests;
#[cfg(test)]
mod fsst_tests;
#[cfg(test)]
mod nested_frame_tests;
#[cfg(test)]
mod type_enc_matrix_tests;
#[cfg(test)]
mod v5_crosscheck_tests;
#[cfg(test)]
mod v5_idx_crosscheck_tests;
#[cfg(test)]
mod vector_frame_tests;
