use super::{ColumnEncoding, MAX_COLUMN_VALUES, choose_encoding};
use crate::columnar_store::ColumnValue;
use std::io;

/// 从字节切片安全取 4 字节并转 u32（边界检查 + 类型转换合一）

// ===== 模块拆分（2026-09-26，自原 848 行单文件按编码族拆出）=====
// 读取工具（get_u32/i64/u16/u64）
mod reader_utils;
// 列级编解码入口
mod column_rw;
// 数值编码族（RLE/delta/bitpack）
mod numeric_codecs;
// 字典与 FSST
mod dict_fsst;
// 单值编解码
mod single_value;

pub use column_rw::*;
pub(crate) use dict_fsst::*;
pub(crate) use numeric_codecs::*;
pub(crate) use reader_utils::*;
pub(crate) use single_value::*;

#[cfg(test)]
mod r23_codec_error_matrix_tests;
