//! CAMAL-Bitcask — 成本感知自适应学习调优器（Bitcask 适配版）
//!
//! 原理论文：SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
//! for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
//!
//! 本实现将 CAMAL 的自适应搜索框架适配到 Bitcask（行写列读）引擎：
//!   原论文搜索 LSM 参数（size_ratio / compaction_style / bloom_bits）
//!   本实现搜索 Bitcask 参数（region_size / gc_threshold / batch_buffer / flush_interval）
//!
//! Bitcask 参数空间：
//!   - region_size_mb: Region 封存阈值 (4~128MB)，控制 rotate 频率
//!   - gc_sealed_threshold: GC 触发的 sealed region 数量 (2~32)
//!   - batch_buffer_kb: 写入缓冲区大小 (64KB~4MB)
//!   - flush_interval_ms: 刷盘间隔 (1~100ms)

use serde::{Deserialize, Serialize};

/// Bitcask 存储引擎配置参数
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BitcaskParams {
    /// Region 封存阈值（MB）：journal 到此大小触发 rotate，构建列索引
    ///   小值 → 索引精确、范围查询快，但 rotate 开销大
    ///   大值 → 写吞吐高，但 Active region 全扫描慢
    pub region_size_mb: u32,

    /// GC 触发阈值：sealed region 积累到此数量触发 compact
    ///   低值 → 空间回收快，但 GC 停顿频繁
    ///   高值 → 吞吐高，但旧版本占空间
    pub gc_sealed_threshold: u32,

    /// 写入缓冲区大小（KB）：攒批后一次刷盘
    ///   大值 → 吞吐高、IO 次数少，但 crash 丢数据多
    ///   小值 → 延迟低、持久性好
    pub batch_buffer_kb: u32,

    /// 刷盘间隔（ms）：定时强制 flush
    ///   短 → 持久性好，但 IO 开销大
    ///   长 → 吞吐高，但 crash 丢数据多
    pub flush_interval_ms: u32,
}

impl Default for BitcaskParams {
    fn default() -> Self {
        BitcaskParams {
            region_size_mb: 64,        // 64MB（与 DEFAULT_MAX_REGION_BYTES 一致）
            gc_sealed_threshold: 8,    // 8 个 sealed region 触发 GC
            batch_buffer_kb: 256,      // 256KB
            flush_interval_ms: 10,     // 10ms
        }
    }
}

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
