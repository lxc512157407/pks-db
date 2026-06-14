//! CAMAL — 成本感知多级自适应学习调优器
//!
//! 基于 SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
//! for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
//!
//! 参数空间：
//!   - size_ratio (T): LSM-tree 大小比率 (2~20)
//!   - compaction_style: leveled / tiered / fifo / hybrid
//!   - memtable_size: 写缓冲大小 (4MB~256MB)
//!   - block_size: SSTable 块大小 (4KB~64KB)
//!   - bloom_bits_per_key: 布隆过滤器精度 (5~20)

use serde::{Deserialize, Serialize};

/// Compaction 策略
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStyle {
    Leveled,
    Tiered,
    Fifo,
    Hybrid,
}

impl std::fmt::Display for CompactionStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactionStyle::Leveled => write!(f, "leveled"),
            CompactionStyle::Tiered => write!(f, "tiered"),
            CompactionStyle::Fifo => write!(f, "fifo"),
            CompactionStyle::Hybrid => write!(f, "hybrid"),
        }
    }
}

/// LSM-tree 配置参数
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LsmParams {
    /// 大小比率 (T): Level(n+1) = T * Level(n)
    pub size_ratio: u32,
    /// Compaction 策略
    pub compaction_style: CompactionStyle,
    /// Memtable 大小 (bytes)
    pub memtable_size: u64,
    /// SSTable block 大小 (bytes)
    pub block_size: u32,
    /// 布隆过滤器 bits per key
    pub bloom_bits_per_key: u32,
}

impl Default for LsmParams {
    fn default() -> Self {
        LsmParams {
            size_ratio: 10,
            compaction_style: CompactionStyle::Leveled,
            memtable_size: 64 * 1024 * 1024, // 64MB
            block_size: 16 * 1024,            // 16KB
            bloom_bits_per_key: 10,
        }
    }
}

/// 工作负载特征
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
        }
    }
}

/// 成本权重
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
