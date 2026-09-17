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

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod compress_types_tests {
    use super::*;

    fn col(orig: usize, comp: usize) -> Option<CompressedColumn> {
        Some(CompressedColumn {
            data: Vec::new(),
            row_count: 100,
            original_size: orig,
            compressed_size: comp,
            ratio: orig as f64 / comp.max(1) as f64,
        })
    }

    /// CompressConfig 默认值锚点
    #[test]
    fn config_defaults_anchor() {
        let c = CompressConfig::default();
        assert_eq!(c.min_size, 256);
        assert!((c.min_ratio - 0.85).abs() < 1e-9);
        assert!(c.enabled);
        assert_eq!(c.compression_level, DEFAULT_COMPRESSION_LEVEL);
        assert_eq!(c.max_decompress_size, MAX_DECOMPRESS_SIZE);
    }

    /// disabled：仅关 enabled，其余继承默认
    #[test]
    fn config_disabled() {
        let c = CompressConfig::disabled();
        assert!(!c.enabled);
        assert_eq!(c.min_size, 256, "其余继承默认");
    }

    /// embedded：更低阈值更激进
    #[test]
    fn config_embedded() {
        let c = CompressConfig::embedded();
        assert_eq!(c.min_size, 128);
        assert!(c.min_ratio > 0.85, "更高压缩比门槛");
    }

    /// from_results：空切片
    #[test]
    fn stats_empty_results() {
        let st = CompressStats::from_results(&[]);
        assert_eq!(st.total_columns, 0);
        assert_eq!(st.compressed_columns, 0);
        assert!((st.avg_ratio - 1.0).abs() < 1e-9, "无压缩列 avg_ratio=1.0");
    }

    /// from_results：混合 Some/None 计数与字节累加
    #[test]
    fn stats_mixed_columns() {
        let results = vec![col(1000, 400), None, col(2000, 1000)];
        let st = CompressStats::from_results(&results);
        assert_eq!(st.total_columns, 3);
        assert_eq!(st.compressed_columns, 2);
        assert_eq!(st.original_bytes, 3000);
        assert_eq!(st.compressed_bytes, 1400);
        // best_ratio = min(2.5, 2.0) = 2.0
        assert!((st.best_ratio - 2.0).abs() < 1e-9);
        // avg_ratio = 1400/3000
        assert!((st.avg_ratio - 1400.0 / 3000.0).abs() < 1e-9);
    }
}
