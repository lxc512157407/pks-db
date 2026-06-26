//! CAMAL-Bitcask — 成本感知自适应学习调优器（Bitcask 适配版）
//!
//! 原理论文：SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
//! for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
//!
//! 本实现将 CAMAL 的自适应搜索框架适配到 Bitcask（行写列读）引擎：
//!   原论文搜索 LSM 参数（size_ratio / compaction_style / bloom_bits）
//!   本实现搜索 Bitcask 参数（region_size / gc_threshold / batch_buffer / flush_interval）
//!
//! S1.23 配置统一：`BitcaskParams` 现为 `crate::config::BitcaskConfig` 的类型别名，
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

/// Bitcask 存储引擎配置参数（统一来源：`crate::config::BitcaskConfig`）
///
/// S1.23 起 `BitcaskParams` 不再独立定义，而是 `BitcaskConfig` 的类型别名，
/// 避免配置双写、字段类型/命名漂移。字段定义见 `crate::config::subconfigs`。
pub type BitcaskParams = crate::config::BitcaskConfig;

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
