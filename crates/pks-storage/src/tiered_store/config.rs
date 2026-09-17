/// 分层存储配置与类型定义
///
/// 定义三层内存分层存储的配置参数、层级枚举和统计结构。
/// 三层架构：
///   Hot  (L1) — 原始 PaxBlock，零延迟访问
///   Warm (L2) — LZ4 压缩的字节，访问需解压（~4GB/s）
///   Cold (L3) — 磁盘 .pax 文件，访问需 I/O
use crate::pax_compress::CompressConfig;

/// 分层存储配置
///
/// BATCH6-🟡-3.6 审计（设计注意）：TieredConfig 派生 Clone，允许绕过构造函数
/// 直接 `TieredConfig { hot_budget: 0, .. }` 构造无效配置（如 hot_budget=0 导致
/// size_aware_promote_allowed 永远返回 false）。当前所有构造路径均使用
/// Default/embedded()/server()，不直接暴露字段；若未来开放用户配置，需在
/// builder 层添加校验（hot_budget > 0, warm_budget > 0, hot < warm 等）。
#[derive(Clone)]
pub struct TieredConfig {
    /// Hot 层最大内存（字节），超出后降级到 Warm
    pub hot_budget: usize,
    /// Warm 层最大内存（字节），超出后淘汰
    pub warm_budget: usize,
    /// 压缩配置
    pub compress_config: CompressConfig,
    /// 是否启用冷块 GC（默认 true）
    pub cold_gc_enabled: bool,
    /// GC 扫描间隔（秒，默认 3600 = 1 小时）
    pub cold_gc_interval_secs: u64,
    /// 冷块保留期（天，默认 7 天）。超过此时间未访问的冷块将被删除。
    pub cold_retention_days: u64,
}

impl Default for TieredConfig {
    fn default() -> Self {
        TieredConfig {
            hot_budget: 64 * 1024 * 1024,   // 64 MB
            warm_budget: 256 * 1024 * 1024, // 256 MB
            compress_config: CompressConfig::default(),
            cold_gc_enabled: true,
            cold_gc_interval_secs: 3600,
            cold_retention_days: 7,
        }
    }
}

impl TieredConfig {
    /// 嵌入式设备：更小的预算
    pub fn embedded() -> Self {
        TieredConfig {
            hot_budget: 8 * 1024 * 1024,   // 8 MB
            warm_budget: 32 * 1024 * 1024, // 32 MB
            compress_config: CompressConfig::embedded(),
            cold_gc_enabled: true,
            cold_gc_interval_secs: 7200,
            cold_retention_days: 3,
        }
    }

    /// 服务器：更大的预算
    pub fn server() -> Self {
        TieredConfig {
            hot_budget: 512 * 1024 * 1024,       // 512 MB
            warm_budget: 2 * 1024 * 1024 * 1024, // 2 GB
            compress_config: CompressConfig::default(),
            cold_gc_enabled: true,
            cold_gc_interval_secs: 1800,
            cold_retention_days: 14,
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

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod tiered_config_tests {
    use super::*;

    #[test]
    fn defaults_anchor() {
        let c = TieredConfig::default();
        assert_eq!(c.hot_budget, 64 * 1024 * 1024);
        assert_eq!(c.warm_budget, 256 * 1024 * 1024);
        assert!(c.cold_gc_enabled);
        assert_eq!(c.cold_gc_interval_secs, 3600);
        assert_eq!(c.cold_retention_days, 7);
    }

    #[test]
    fn embedded_smaller_budgets() {
        let c = TieredConfig::embedded();
        assert_eq!(c.hot_budget, 8 * 1024 * 1024);
        assert_eq!(c.warm_budget, 32 * 1024 * 1024);
        assert_eq!(c.cold_retention_days, 3);
    }

    #[test]
    fn server_larger_budgets() {
        let c = TieredConfig::server();
        assert_eq!(c.hot_budget, 512 * 1024 * 1024);
        assert_eq!(c.warm_budget, 2 * 1024 * 1024 * 1024);
        assert_eq!(c.cold_retention_days, 14);
    }

    #[test]
    fn tier_variants_distinct() {
        assert_ne!(Tier::Hot, Tier::Warm);
        assert_ne!(Tier::Warm, Tier::Cold);
    }
}
