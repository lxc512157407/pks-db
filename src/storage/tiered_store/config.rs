/// 分层存储配置与类型定义
///
/// 定义三层内存分层存储的配置参数、层级枚举和统计结构。
/// 三层架构：
///   Hot  (L1) — 原始 PaxBlock，零延迟访问
///   Warm (L2) — LZ4 压缩的字节，访问需解压（~4GB/s）
///   Cold (L3) — 磁盘 .pax 文件，访问需 I/O
use crate::storage::pax_compress::CompressConfig;

/// 分层存储配置
#[derive(Clone)]
pub struct TieredConfig {
    /// Hot 层最大内存（字节），超出后降级到 Warm
    pub hot_budget: usize,
    /// Warm 层最大内存（字节），超出后淘汰
    pub warm_budget: usize,
    /// 压缩配置
    pub compress_config: CompressConfig,
}

impl Default for TieredConfig {
    fn default() -> Self {
        TieredConfig {
            hot_budget: 64 * 1024 * 1024,   // 64 MB
            warm_budget: 256 * 1024 * 1024,  // 256 MB
            compress_config: CompressConfig::default(),
        }
    }
}

impl TieredConfig {
    /// 嵌入式设备：更小的预算
    pub fn embedded() -> Self {
        TieredConfig {
            hot_budget: 8 * 1024 * 1024,     // 8 MB
            warm_budget: 32 * 1024 * 1024,   // 32 MB
            compress_config: CompressConfig::embedded(),
        }
    }

    /// 服务器：更大的预算
    pub fn server() -> Self {
        TieredConfig {
            hot_budget: 512 * 1024 * 1024,   // 512 MB
            warm_budget: 2 * 1024 * 1024 * 1024, // 2 GB
            compress_config: CompressConfig::default(),
        }
    }
}

/// 块在哪个层
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tier {
    /// Hot 层 — 原始数据在内存
    Hot,
    /// Warm 层 — LZ4 压缩在内存
    Warm,
    /// Cold 层 — 在磁盘
    Cold,
}

/// 分层存储统计
#[derive(Debug, Clone, Default)]
pub struct TieredStats {
    /// Hot 层块数
    pub hot_blocks: usize,
    /// Warm 层块数
    pub warm_blocks: usize,
    /// Cold 层块数（磁盘上的）
    pub cold_blocks: usize,
    /// Hot 层内存占用
    pub hot_memory: usize,
    /// Warm 层内存占用
    pub warm_memory: usize,
    /// 累计 Hot→Warm 降级次数
    pub demotions: u64,
    /// 累计 Warm→Hot 晋升次数
    pub promotions: u64,
    /// 累计 Warm→Cold 淘汰次数
    pub evictions: u64,
    /// 累计节省的内存（字节）
    pub memory_saved: usize,
}
