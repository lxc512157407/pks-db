//! 压缩相关数据类型定义
//!
//! 包含 CompressedColumn、CompressConfig 和 CompressStats。

use serde::{Deserialize, Serialize};

/// 列级压缩结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressedColumn {
    /// 压缩后的字节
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

pub const DEFAULT_COMPRESSION_LEVEL: i32 = 3;
pub const MAX_DECOMPRESS_SIZE: usize = 256 * 1024 * 1024;

/// 压缩阈值配置
#[derive(Clone)]
pub struct CompressConfig {
    /// 最小压缩阈值（字节），低于此值不压缩
    pub min_size: usize,
    /// 最小压缩比，低于此值保留原始数据
    pub min_ratio: f64,
    /// 是否启用压缩
    pub enabled: bool,
    /// 压缩级别
    pub compression_level: i32,
    /// 最大解压大小（字节）
    pub max_decompress_size: usize,
}

impl Default for CompressConfig {
    fn default() -> Self {
        CompressConfig {
            min_size: 256,
            min_ratio: 0.85,
            enabled: true,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
            max_decompress_size: MAX_DECOMPRESS_SIZE,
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
            ..Self::default()
        }
    }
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
        let compressed: Vec<&CompressedColumn> =
            results.iter().filter_map(|r| r.as_ref()).collect();
        let compressed_columns = compressed.len();

        let original_bytes: usize = compressed.iter().map(|c| c.original_size).sum();
        let compressed_bytes: usize = compressed.iter().map(|c| c.compressed_size).sum();

        let best_ratio = compressed.iter().map(|c| c.ratio).fold(f64::MAX, f64::min);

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
