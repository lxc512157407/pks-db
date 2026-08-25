//! 列级压缩核心逻辑
//!
//! 提供列数据压缩、解压和批量压缩功能。

use super::codec::{deserialize_column, serialize_column};
use super::types::{CompressConfig, CompressedColumn, MAX_DECOMPRESS_SIZE};
use crate::columnar_store::ColumnBlock;
use std::io;

/// 压缩列数据
///
/// 返回 None 如果压缩不值得（压缩比不达标）
pub fn compress_column(column: &ColumnBlock, config: &CompressConfig) -> Option<CompressedColumn> {
    // 判空用 row_count（push/get/from_slice 一致维护的权威行数），不能用
    // data.is_empty()——push 构造的块值在 pending 缓冲、data 仍为初始空
    // TypedColumn，按 data 判空会把未 finalize 的非空列静默跳过（真数据丢失压缩）。
    if !config.enabled || column.row_count == 0 {
        return None;
    }

    let raw = serialize_column(column);
    let original_size = raw.len();

    if original_size < config.min_size {
        return None;
    }

    let compressed = zstd::stream::encode_all(raw.as_slice(), config.compression_level).ok()?;
    let compressed_size = compressed.len();
    let ratio = compressed_size as f64 / original_size as f64;

    if ratio > config.min_ratio {
        return None;
    }

    Some(CompressedColumn {
        data: compressed,
        // row_count 用权威行数（与判空门同源）：push 构造的块 data 仍为空
        // TypedColumn，data.len() 会把未 finalize 的列记成 0 行。
        row_count: column.row_count,
        original_size,
        compressed_size,
        ratio,
    })
}

/// 解压列数据
pub fn decompress_column(
    compressed: &CompressedColumn,
) -> io::Result<Vec<crate::columnar_store::ColumnValue>> {
    decompress_column_with_limit(compressed, MAX_DECOMPRESS_SIZE)
}

/// 按配置上限解压列数据
pub fn decompress_column_with_config(
    compressed: &CompressedColumn,
    config: &CompressConfig,
) -> io::Result<Vec<crate::columnar_store::ColumnValue>> {
    decompress_column_with_limit(compressed, config.max_decompress_size)
}

fn decompress_column_with_limit(
    compressed: &CompressedColumn,
    max_decompress_size: usize,
) -> io::Result<Vec<crate::columnar_store::ColumnValue>> {
    if compressed.original_size > max_decompress_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "decompressed size {} exceeds limit {}",
                compressed.original_size, max_decompress_size
            ),
        ));
    }

    let raw = zstd::stream::decode_all(compressed.data.as_slice())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    if raw.len() != compressed.original_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "decompressed size mismatch",
        ));
    }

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
