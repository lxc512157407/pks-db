//! 列级 LZ4 压缩核心逻辑
//!
//! 提供列数据压缩、解压和批量压缩功能。

use super::codec::{deserialize_column, serialize_column};
use super::types::{CompressConfig, CompressedColumn};
use crate::storage::columnar_store::ColumnBlock;
use std::io;

/// LZ4 压缩列数据
///
/// 返回 None 如果压缩不值得（压缩比不达标）
pub fn compress_column(column: &ColumnBlock, config: &CompressConfig) -> Option<CompressedColumn> {
    if !config.enabled || column.data.is_empty() {
        return None;
    }

    let raw = serialize_column(column);
    let original_size = raw.len();

    if original_size < config.min_size {
        return None;
    }

    let compressed = lz4_flex::compress(&raw);
    let compressed_size = compressed.len();
    let ratio = compressed_size as f64 / original_size as f64;

    if ratio > config.min_ratio {
        return None;
    }

    Some(CompressedColumn {
        data: compressed,
        row_count: column.data.len(),
        original_size,
        compressed_size,
        ratio,
    })
}

/// LZ4 解压列数据
pub fn decompress_column(
    compressed: &CompressedColumn,
) -> io::Result<Vec<crate::storage::columnar_store::ColumnValue>> {
    let raw = lz4_flex::decompress(&compressed.data, compressed.original_size)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    deserialize_column(&raw)
}

/// 批量压缩多列
pub fn compress_columns(
    columns: &[ColumnBlock],
    config: &CompressConfig,
) -> Vec<Option<CompressedColumn>> {
    columns
        .iter()
        .map(|col| compress_column(col, config))
        .collect()
}
