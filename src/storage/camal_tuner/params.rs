//! CAMAL-Bitcask — 成本感知自适应学习调优器（Bitcask 适配版）
//!
//! 原理论文：SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
//! for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
//!
//! 本实现将 CAMAL 的自适应搜索框架适配到 Bitcask（行写列读）引擎：
//!   原论文搜索 LSM 参数（size_ratio / compaction_style / bloom_bits）
//!   本实现搜索 Bitcask 参数（region_size / gc_threshold / batch_buffer / flush_interval）
//!
//! S1.23 配置统一：`BitcaskParams` 现为 `pks_common::storage_config::BitcaskConfig` 的类型别名，
//! 全项目使用单一来源的 Bitcask 配置定义（字段类型 u64/usize，字段名 gc_threshold_regions）。
//!
//! Bitcask 参数空间：
//!   - region_size_mb: Region 封存阈值 (4~128MB)，控制 rotate 频率
//!   - gc_threshold_regions: GC 触发的 sealed region 数量 (2~32)
//!   - batch_buffer_kb: 写入缓冲区大小 (64KB~4MB)
//!   - flush_interval_ms: 刷盘间隔 (1~100ms)
//!
//! 实现成熟度: [Partial]

use serde::{Deserialize, Serialize};

/// Bitcask 存储引擎配置参数（统一来源：`pks_common::storage_config::BitcaskConfig`）
///
/// S1.23 起 `BitcaskParams` 不再独立定义，而是 `BitcaskConfig` 的类型别名，
/// 避免配置双写、字段类型/命名漂移。字段定义见 `pks_common::storage_config`。
pub type BitcaskParams = pks_common::storage_config::BitcaskConfig;

/// 工作负载特征（保留原 CAMAL 的负载画像）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkloadProfile {
    /// 写入比例 (0.0 - 1.0)
    pub write_ratio: f64,
    /// 读取比例 (0.0 - 1.0)
    pub read_ratio: f64,
    /// 范围查询比例 (0.0 - 1.0)
    pub range_ratio: f64,
    /// 数据总大小 (bytes)
    pub data_size: u64,
    /// 键平均大小 (bytes)
    pub key_size: u32,
    /// 值平均大小 (bytes)
    pub value_size: u32,
    /// 更新频率 (0.0 - 1.0)：同 key 多次写入的比例，影响空间放大
    pub update_frequency: f64,
}

impl Default for WorkloadProfile {
    fn default() -> Self {
        WorkloadProfile {
            write_ratio: 0.5,
            read_ratio: 0.4,
            range_ratio: 0.1,
            data_size: 1024 * 1024 * 1024, // 1GB
            key_size: 16,
            value_size: 256,
            update_frequency: 0.2,
        }
    }
}

/// 成本权重（W/A/R/S 各维度权重）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostWeights {
    pub write_weight: f64,
    pub read_weight: f64,
    pub space_weight: f64,
}

impl Default for CostWeights {
    fn default() -> Self {
        CostWeights {
            write_weight: 1.0,
            read_weight: 1.0,
            space_weight: 0.3,
        }
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：CAMAL 参数覆盖率测试
// ============================================================================

#[cfg(test)]
mod params_tests {
    use super::*;

    #[test]
    fn workload_profile_default_values() {
        let wp = WorkloadProfile::default();
        assert!((wp.write_ratio - 0.5).abs() < f64::EPSILON);
        assert!((wp.read_ratio - 0.4).abs() < f64::EPSILON);
        assert!((wp.range_ratio - 0.1).abs() < f64::EPSILON);
        assert_eq!(wp.data_size, 1024 * 1024 * 1024);
        assert_eq!(wp.key_size, 16);
        assert_eq!(wp.value_size, 256);
        assert!((wp.update_frequency - 0.2).abs() < f64::EPSILON);
    }

    #[test]
    fn workload_profile_serde_roundtrip() {
        let wp = WorkloadProfile {
            write_ratio: 0.7,
            read_ratio: 0.2,
            range_ratio: 0.1,
            data_size: 500 * 1024 * 1024,
            key_size: 32,
            value_size: 512,
            update_frequency: 0.3,
        };
        let json = serde_json::to_string(&wp).unwrap();
        let deserialized: WorkloadProfile = serde_json::from_str(&json).unwrap();
        assert!((deserialized.write_ratio - 0.7).abs() < f64::EPSILON);
        assert!((deserialized.read_ratio - 0.2).abs() < f64::EPSILON);
        assert_eq!(deserialized.data_size, 500 * 1024 * 1024);
    }

    #[test]
    fn cost_weights_default_values() {
        let cw = CostWeights::default();
        assert!((cw.write_weight - 1.0).abs() < f64::EPSILON);
        assert!((cw.read_weight - 1.0).abs() < f64::EPSILON);
        assert!((cw.space_weight - 0.3).abs() < f64::EPSILON);
    }

    #[test]
    fn cost_weights_serde_roundtrip() {
        let cw = CostWeights {
            write_weight: 2.0,
            read_weight: 0.5,
            space_weight: 1.5,
        };
        let json = serde_json::to_string(&cw).unwrap();
        let deserialized: CostWeights = serde_json::from_str(&json).unwrap();
        assert!((deserialized.write_weight - 2.0).abs() < f64::EPSILON);
        assert!((deserialized.read_weight - 0.5).abs() < f64::EPSILON);
        assert!((deserialized.space_weight - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn workload_profile_clone() {
        let wp = WorkloadProfile::default();
        let cloned = wp.clone();
        assert!((cloned.write_ratio - wp.write_ratio).abs() < f64::EPSILON);
        assert_eq!(cloned.data_size, wp.data_size);
    }

    #[test]
    fn cost_weights_clone() {
        let cw = CostWeights::default();
        let cloned = cw.clone();
        assert!((cloned.write_weight - cw.write_weight).abs() < f64::EPSILON);
    }

    #[test]
    fn workload_profile_debug() {
        let wp = WorkloadProfile::default();
        let debug = format!("{:?}", wp);
        assert!(debug.contains("WorkloadProfile"));
        assert!(debug.contains("write_ratio"));
    }

    #[test]
    fn cost_weights_debug() {
        let cw = CostWeights::default();
        let debug = format!("{:?}", cw);
        assert!(debug.contains("CostWeights"));
    }

    // ==================== 深度bug猎杀 ====================

    /// bug猎杀：write_ratio + read_ratio + range_ratio 不一定和为1
    /// 但 default 应该和为1
    #[test]
    fn workload_profile_default_ratios_sum_to_one() {
        let wp = WorkloadProfile::default();
        let sum = wp.write_ratio + wp.read_ratio + wp.range_ratio;
        assert!(
            (sum - 1.0).abs() < f64::EPSILON,
            "默认比率之和应为1.0，实际: {}",
            sum
        );
    }

    /// bug猎杀：WorkloadProfile 的边界值
    #[test]
    fn workload_profile_zero_values() {
        let wp = WorkloadProfile {
            write_ratio: 0.0,
            read_ratio: 0.0,
            range_ratio: 0.0,
            data_size: 0,
            key_size: 0,
            value_size: 0,
            update_frequency: 0.0,
        };
        let json = serde_json::to_string(&wp).unwrap();
        let deserialized: WorkloadProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.data_size, 0);
    }

    /// bug猎杀：CostWeights 的零权重
    #[test]
    fn cost_weights_zero_weights() {
        let cw = CostWeights {
            write_weight: 0.0,
            read_weight: 0.0,
            space_weight: 0.0,
        };
        let json = serde_json::to_string(&cw).unwrap();
        let deserialized: CostWeights = serde_json::from_str(&json).unwrap();
        assert!((deserialized.write_weight).abs() < f64::EPSILON);
    }

    /// bug猎杀：CostWeights 的负权重（可能有特殊含义）
    #[test]
    fn cost_weights_negative_weights() {
        let cw = CostWeights {
            write_weight: -1.0,
            read_weight: -2.0,
            space_weight: -3.0,
        };
        let json = serde_json::to_string(&cw).unwrap();
        let deserialized: CostWeights = serde_json::from_str(&json).unwrap();
        assert!((deserialized.write_weight + 1.0).abs() < f64::EPSILON);
    }

    /// bug猎杀：WorkloadProfile 的极大值
    #[test]
    fn workload_profile_large_values() {
        let wp = WorkloadProfile {
            write_ratio: 1.0,
            read_ratio: 1.0,
            range_ratio: 1.0,
            data_size: u64::MAX,
            key_size: u32::MAX,
            value_size: u32::MAX,
            update_frequency: 1.0,
        };
        let json = serde_json::to_string(&wp).unwrap();
        let deserialized: WorkloadProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.data_size, u64::MAX);
        assert_eq!(deserialized.key_size, u32::MAX);
    }
}
