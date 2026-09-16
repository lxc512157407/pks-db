//! CPU 缓存层级探测
//!
//! 启动时通过 CPUID 指令读取 L1/L2/L3 缓存大小，缓存到全局静态变量。
//! 用于自适应 batch 大小计算（见 insert.rs）。
//!
//! x86/x64 平台使用 raw-cpuid 直接查询 CPU 硬件寄存器。
//! 非 x86 平台回退到合理默认值。

use once_cell::sync::Lazy;

/// CPU 缓存信息（字节）
#[derive(Debug, Clone, Copy)]
pub struct CacheInfo {
    /// L1 数据缓存（每核独占），典型 32-64KB
    pub l1_bytes: usize,
    /// L2 缓存（每核独占），典型 256KB-1MB
    pub l2_bytes: usize,
    /// L3 缓存（所有核共享），典型 8-256MB
    pub l3_bytes: usize,
}

impl CacheInfo {
    /// 默认值（无法探测时的回退）
    const DEFAULT: Self = Self {
        l1_bytes: 64 * 1024,        // 64KB
        l2_bytes: 1024 * 1024,      // 1MB
        l3_bytes: 32 * 1024 * 1024, // 32MB
    };
}

/// 探测 CPU 缓存大小
fn detect_cache() -> CacheInfo {
    #[cfg(target_arch = "x86_64")]
    {
        use raw_cpuid::CpuId;
        let cpuid = CpuId::new();

        let mut l1 = 0usize;
        let mut l2 = 0usize;
        let mut l3 = 0usize;

        // CPUID 04H：遍历每个 cache leaf
        if let Some(detect) = cpuid.get_cache_parameters() {
            for cache in detect {
                let level = cache.level();
                let size = cache.associativity()
                    * cache.physical_line_partitions()
                    * cache.coherency_line_size()
                    * cache.sets();
                match level {
                    1 => l1 = l1.max(size),
                    2 => l2 = l2.max(size),
                    3 => l3 = l3.max(size),
                    _ => {}
                }
            }
        }

        CacheInfo {
            l1_bytes: if l1 > 0 {
                l1
            } else {
                CacheInfo::DEFAULT.l1_bytes
            },
            l2_bytes: if l2 > 0 {
                l2
            } else {
                CacheInfo::DEFAULT.l2_bytes
            },
            l3_bytes: if l3 > 0 {
                l3
            } else {
                CacheInfo::DEFAULT.l3_bytes
            },
        }
    }

    #[cfg(not(target_arch = "x86_64"))]
    {
        CacheInfo::DEFAULT
    }
}

/// 全局缓存信息（启动时探测一次）
pub static CACHE: Lazy<CacheInfo> = Lazy::new(detect_cache);

/// 每线程最优工作集大小（字节）
///
/// 策略：min(L2, L3 / 逻辑核数)
///
/// - L2 是每核独占的，不随线程数变化
/// - L3 是所有核共享的，按逻辑核数分摊
/// - 取较小值保证工作集不溢出
///
/// 单线程/少线程：L3 分摊 > L2 → 用 L2（独占，延迟 4ns vs L3 12ns）
/// 多线程：L3 分摊 < L2 → 用 L3 分摊（否则 cache thrashing）
pub fn optimal_workset_per_thread() -> usize {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    let l3_share = CACHE.l3_bytes / logical;
    l3_share.min(CACHE.l2_bytes).max(256 * 1024) // 下限 256KB
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// CACHE 静态量：三级缓存均非零（探测成功或回退默认）
    #[test]
    fn cache_levels_nonzero() {
        assert!(CACHE.l1_bytes > 0, "L1 非零");
        assert!(CACHE.l2_bytes > 0, "L2 非零");
        assert!(CACHE.l3_bytes > 0, "L3 非零");
        // x86_64 实机探测值或默认值都在合理量级区间
        assert!(CACHE.l1_bytes >= 16 * 1024 && CACHE.l1_bytes <= 1024 * 1024);
        assert!(CACHE.l2_bytes >= 64 * 1024 && CACHE.l2_bytes <= 64 * 1024 * 1024);
        assert!(CACHE.l3_bytes >= 1024 * 1024 && CACHE.l3_bytes <= 1024 * 1024 * 1024);
    }

    /// 默认回退常量：64KB / 1MB / 32MB（文档契约）
    #[test]
    fn default_fallback_constants() {
        assert_eq!(CacheInfo::DEFAULT.l1_bytes, 64 * 1024);
        assert_eq!(CacheInfo::DEFAULT.l2_bytes, 1024 * 1024);
        assert_eq!(CacheInfo::DEFAULT.l3_bytes, 32 * 1024 * 1024);
    }

    /// 工作集策略：min(L2, L3/核数) 且下限 256KB
    #[test]
    fn optimal_workset_respects_floor_and_formula() {
        let ws = optimal_workset_per_thread();
        assert!(ws >= 256 * 1024, "下限 256KB，got {}KB", ws / 1024);
        let logical = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(8);
        let expected = (CACHE.l3_bytes / logical).min(CACHE.l2_bytes).max(256 * 1024);
        assert_eq!(ws, expected, "与公式 min(L3/n, L2).max(256KB) 一致");
    }

    /// CacheInfo：Copy/Clone/Debug 派生可用（消费方依赖）
    #[test]
    fn cache_info_derives_copy_debug() {
        let a = *CACHE;
        let b = a; // Copy
        assert_eq!(a.l1_bytes, b.l1_bytes);
        let _s = format!("{a:?}"); // Debug
    }
}
