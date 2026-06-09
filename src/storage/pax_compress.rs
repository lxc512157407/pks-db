/// 列级 LZ4 压缩
///
/// 设计思想：
///   - 列存天然适合压缩（同类型数据连续存储）
///   - LZ4 解压速度 4GB/s+（StarRocks/DuckDB 默认选择）
///   - 压缩比: 通常 2-5x（整数列更高，BitPacked 可达 10x+）
///   - 自适应策略：只压缩收益明显的列（阈值可配）
///
/// 参考：
///   - StarRocks: LZ4 默认，zstd 可选
///   - Apache Arrow: Dictionary + RLE + BitPacking
///   - columnar_store.rs: 已有 Encoding 枚举（逻辑表示）
///
/// 三层压缩策略：
///   Layer 1: 轻量编码（RLE/Dictionary/BitPacked）— 已有 auto_encode()
///   Layer 2: LZ4 字节压缩 — 本文件实现
///   Layer 3: (未来) zstd 高压缩比 — 冷数据
use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use std::io;

/// 列级压缩结果
#[derive(Debug, Clone)]
pub struct CompressedColumn {
    /// LZ4 压缩后的字节
    pub data: Vec<u8>,
    /// 原始行数
    pub row_count: usize,
    /// 原始字节大小
    pub original_size: usize,
    /// 压缩后字节大小
    pub compressed_size: usize,
    /// 压缩比 = original_size / compressed_size
    pub ratio: f64,
}

/// 压缩阈值配置
#[derive(Clone)]
pub struct CompressConfig {
    /// 最小压缩阈值（字节），低于此值不压缩
    pub min_size: usize,
    /// 最小压缩比，低于此值保留原始数据
    pub min_ratio: f64,
    /// 是否启用压缩
    pub enabled: bool,
}

impl Default for CompressConfig {
    fn default() -> Self {
        CompressConfig {
            min_size: 256,   // 256B 以下不压缩
            min_ratio: 0.85, // 压缩后 > 85% 原始大小 → 不值得
            enabled: true,
        }
    }
}

impl CompressConfig {
    pub fn disabled() -> Self {
        CompressConfig {
            enabled: false,
            ..Self::default()
        }
    }

    /// 嵌入式设备：更低阈值，更激进压缩
    pub fn embedded() -> Self {
        CompressConfig {
            min_size: 128,
            min_ratio: 0.9,
            enabled: true,
        }
    }
}

/// 将 ColumnBlock 序列化为字节（用于压缩前）
///
/// 布局：[tag:1][data...] 紧凑二进制
///   - Null: [0x00]
///   - Int64: [0x01][8 bytes LE]
///   - Float64: [0x02][8 bytes LE]
///   - String: [0x03][len:2][bytes]
///   - Bool: [0x04][1 byte]
pub fn serialize_column(column: &ColumnBlock) -> Vec<u8> {
    let estimated_size = column.data.len() * 12; // 粗估
    let mut buf = Vec::with_capacity(estimated_size);

    for cv in &column.data {
        match cv {
            ColumnValue::Null => buf.push(0x00),
            ColumnValue::Int64(v) => {
                buf.push(0x01);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            ColumnValue::Float64(v) => {
                buf.push(0x02);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            ColumnValue::String(s) => {
                buf.push(0x03);
                let sb = s.as_bytes();
                let len = sb.len() as u16;
                buf.extend_from_slice(&len.to_le_bytes());
                buf.extend_from_slice(sb);
            }
            ColumnValue::Bool(b) => {
                buf.push(0x04);
                buf.push(if *b { 1 } else { 0 });
            }
        }
    }

    buf
}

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

    // 压缩比不够好，不值得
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
///
/// 返回反序列化后的 ColumnValue Vec
pub fn decompress_column(compressed: &CompressedColumn) -> io::Result<Vec<ColumnValue>> {
    let raw = lz4_flex::decompress(&compressed.data, compressed.original_size)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    deserialize_column(&raw)
}

/// 从字节反序列化 ColumnValue Vec
fn deserialize_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let mut values = Vec::new();
    let mut pos = 0;

    while pos < data.len() {
        let tag = data[pos];
        pos += 1;

        match tag {
            0x00 => values.push(ColumnValue::Null),
            0x01 => {
                if pos + 8 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Int64"));
                }
                let v = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                values.push(ColumnValue::Int64(v));
                pos += 8;
            }
            0x02 => {
                if pos + 8 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Float64"));
                }
                let v = f64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                values.push(ColumnValue::Float64(v));
                pos += 8;
            }
            0x03 => {
                if pos + 2 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "String len"));
                }
                let len = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                pos += 2;
                if pos + len > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "String data"));
                }
                let s = String::from_utf8_lossy(&data[pos..pos + len]).to_string();
                values.push(ColumnValue::String(s));
                pos += len;
            }
            0x04 => {
                if pos >= data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Bool"));
                }
                values.push(ColumnValue::Bool(data[pos] != 0));
                pos += 1;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unknown column value tag: {}", tag),
                ))
            }
        }
    }

    Ok(values)
}

/// 批量压缩多列
///
/// 返回每列的压缩结果（None = 未压缩）
pub fn compress_columns(
    columns: &[ColumnBlock],
    config: &CompressConfig,
) -> Vec<Option<CompressedColumn>> {
    columns.iter().map(|col| compress_column(col, config)).collect()
}

/// 计算压缩统计
pub struct CompressStats {
    pub total_columns: usize,
    pub compressed_columns: usize,
    pub original_bytes: usize,
    pub compressed_bytes: usize,
    pub best_ratio: f64,
    pub avg_ratio: f64,
}

impl CompressStats {
    pub fn from_results(results: &[Option<CompressedColumn>]) -> Self {
        let total_columns = results.len();
        let compressed: Vec<&CompressedColumn> = results.iter().filter_map(|r| r.as_ref()).collect();
        let compressed_columns = compressed.len();

        let original_bytes: usize = compressed.iter().map(|c| c.original_size).sum();
        let compressed_bytes: usize = compressed.iter().map(|c| c.compressed_size).sum();

        let best_ratio = compressed
            .iter()
            .map(|c| c.ratio)
            .fold(f64::MAX, f64::min);

        let avg_ratio = if compressed_columns > 0 {
            compressed_bytes as f64 / original_bytes as f64
        } else {
            1.0
        };

        CompressStats {
            total_columns,
            compressed_columns,
            original_bytes,
            compressed_bytes,
            best_ratio,
            avg_ratio,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_int_column(values: &[i64]) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.row_count = values.len();
        for &v in values {
            col.data.push(ColumnValue::Int64(v));
            col.null_bitmap.push(false);
        }
        col
    }

    fn make_string_column(values: &[&str]) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.row_count = values.len();
        for &s in values {
            col.data.push(ColumnValue::String(s.to_string()));
            col.null_bitmap.push(false);
        }
        col
    }

    #[test]
    fn test_compress_decompress_int() {
        let col = make_int_column(&(0..1000).collect::<Vec<_>>());
        let config = CompressConfig::default();

        let compressed = compress_column(&col, &config).unwrap();
        assert!(compressed.ratio < 1.0);
        assert!(compressed.compressed_size < compressed.original_size);

        let decompressed = decompress_column(&compressed).unwrap();
        assert_eq!(decompressed.len(), 1000);
        for (i, cv) in decompressed.iter().enumerate() {
            assert_eq!(*cv, ColumnValue::Int64(i as i64));
        }
    }

    #[test]
    fn test_compress_decompress_string() {
        let col = make_string_column(&["hello"; 500]);
        let config = CompressConfig::default();

        let compressed = compress_column(&col, &config).unwrap();
        // 重复字符串压缩比应该很高
        assert!(compressed.ratio < 0.5, "ratio = {}", compressed.ratio);

        let decompressed = decompress_column(&compressed).unwrap();
        assert_eq!(decompressed.len(), 500);
    }

    #[test]
    fn test_skip_small_column() {
        let col = make_int_column(&[1, 2, 3]);
        let config = CompressConfig::default();
        assert!(compress_column(&col, &config).is_none());
    }

    #[test]
    fn test_disabled() {
        let col = make_int_column(&(0..10000).collect::<Vec<_>>());
        let config = CompressConfig::disabled();
        assert!(compress_column(&col, &config).is_none());
    }

    #[test]
    fn test_compress_stats() {
        let cols = vec![
            make_int_column(&(0..1000).collect::<Vec<_>>()),
            make_string_column(&["hello"; 500]),
            make_int_column(&[1, 2, 3]), // too small
        ];
        let config = CompressConfig::default();
        let results = compress_columns(&cols, &config);
        let stats = CompressStats::from_results(&results);

        assert_eq!(stats.total_columns, 3);
        assert_eq!(stats.compressed_columns, 2);
        assert!(stats.avg_ratio < 1.0);
    }
}
