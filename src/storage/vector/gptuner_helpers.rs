//! GPTuner 辅助类型与工具函数（从 gptuner.rs 拆分）
//!
//! 实现成熟度: [Partial]
//!
//! 包含独立的数据结构定义和格式化辅助函数，
//! 不依赖 GPTuner 主结构体状态。

use std::collections::HashMap;

use super::litune::TunableParam;

/// 数据集特征画像
#[derive(Debug, Clone)]
pub struct DatasetProfile {
    /// 向量数量
    pub vector_count: usize,
    /// 向量维度
    pub dimensions: usize,
    /// 平均查询延迟（微秒）
    pub avg_query_latency_us: f32,
    /// 目标召回率
    pub target_recall: f32,
    /// 过滤选择率（0.0~1.0，1.0=无过滤）
    pub filter_selectivity: f32,
    /// 数据增长速率（向量/天）
    pub growth_rate: usize,
    /// 是否有 SSD
    pub has_ssd: bool,
    /// 可用内存（MB）
    pub memory_mb: usize,
}

/// GPTuner 统计
#[derive(Debug, Clone)]
pub struct GPTunerStats {
    pub recommendation_count: usize,
    pub initialized: bool,
    pub best_params: HashMap<TunableParam, usize>,
    pub last_confidence: f32,
}

/// 格式化向量数量为人类可读字符串（K/M 后缀）
pub(super) fn format_count(n: usize) -> String {
    // BUG 修复：
    // 1. 用 f64 替代 f32（f32 仅 24 位尾数，>2^24 的 usize 丢精度）
    // 2. K 分支四舍五入越界（如 999_999 → 1000K）时晋升为 M，保持单调性
    if n < 1_000 {
        format!("{}", n)
    } else if n < 1_000_000 {
        let k = n as f64 / 1000.0;
        if k.round() >= 1000.0 {
            // 四舍五入到 1000K，晋升为 M（与 1_000_000 的 "1.0M" 衔接一致）
            format!("{:.1}M", n as f64 / 1_000_000.0)
        } else {
            format!("{:.0}K", k)
        }
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：GPTuner 辅助类型覆盖率测试
// ============================================================================

#[cfg(test)]
mod gptuner_helpers_tests {
    use super::*;

    #[test]
    fn format_count_zero() {
        assert_eq!(format_count(0), "0");
    }

    #[test]
    fn format_count_small() {
        assert_eq!(format_count(999), "999");
    }

    #[test]
    fn format_count_one_k() {
        assert_eq!(format_count(1000), "1K");
    }

    #[test]
    fn format_count_500k() {
        assert_eq!(format_count(500_000), "500K");
    }

    #[test]
    fn format_count_999k() {
        // BUG 修复后：999_999 四舍五入到 1000K，晋升为 M
        assert_eq!(format_count(999_999), "1.0M");
    }

    #[test]
    fn format_count_one_m() {
        assert_eq!(format_count(1_000_000), "1.0M");
    }

    #[test]
    fn format_count_5m() {
        assert_eq!(format_count(5_000_000), "5.0M");
    }

    #[test]
    fn format_count_10m() {
        assert_eq!(format_count(10_000_000), "10.0M");
    }

    #[test]
    fn dataset_profile_clone() {
        let dp = DatasetProfile {
            vector_count: 1000,
            dimensions: 128,
            avg_query_latency_us: 100.0,
            target_recall: 0.95,
            filter_selectivity: 0.5,
            growth_rate: 100,
            has_ssd: true,
            memory_mb: 8192,
        };
        let cloned = dp.clone();
        assert_eq!(cloned.vector_count, 1000);
        assert_eq!(cloned.dimensions, 128);
        assert!((cloned.target_recall - 0.95).abs() < f32::EPSILON);
        assert!(cloned.has_ssd);
    }

    #[test]
    fn dataset_profile_debug() {
        let dp = DatasetProfile {
            vector_count: 1000,
            dimensions: 128,
            avg_query_latency_us: 100.0,
            target_recall: 0.95,
            filter_selectivity: 0.5,
            growth_rate: 100,
            has_ssd: true,
            memory_mb: 8192,
        };
        let debug = format!("{:?}", dp);
        assert!(debug.contains("DatasetProfile"));
        assert!(debug.contains("vector_count"));
    }

    #[test]
    fn gptuner_stats_clone() {
        let stats = GPTunerStats {
            recommendation_count: 42,
            initialized: true,
            best_params: HashMap::new(),
            last_confidence: 0.85,
        };
        let cloned = stats.clone();
        assert_eq!(cloned.recommendation_count, 42);
        assert!(cloned.initialized);
        assert!((cloned.last_confidence - 0.85).abs() < f32::EPSILON);
    }

    #[test]
    fn gptuner_stats_debug() {
        let stats = GPTunerStats {
            recommendation_count: 0,
            initialized: false,
            best_params: HashMap::new(),
            last_confidence: 0.0,
        };
        let debug = format!("{:?}", stats);
        assert!(debug.contains("GPTunerStats"));
    }

    // ==================== 深度bug猎杀 ====================

    /// bug猎杀：format_count 边界值
    #[test]
    fn format_count_boundary_999_to_1000() {
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1K");
    }

    /// 🔴 BUG：format_count 999_999 四舍五入越界为 "1000K"
    /// 999_999/1000 = 999.999，{:.0} 四舍五入为 1000，输出 "1000K"。
    /// 但 "1000K" 数值上等于 1.0M，显示应自动晋升到 M 级别（与 1_000_000 的 "1.0M" 一致）。
    /// 否则出现 999_999 → "1000K" > 1_000_000 → "1.0M" 的反直觉排序。
    #[test]
    fn bug_format_count_round_up_overflow() {
        let r = format_count(999_999);
        // "1000K" 是 bug：K 值达到 1000 应晋升为 M
        assert!(
            !r.starts_with("1000K"),
            "BUG: 999_999 → '{}' 不应是 '1000K'，应晋升为 '1.0M'",
            r
        );
    }

    /// 🔴 BUG：format_count 大数精度丢失（as f32 只有 24 位尾数）
    #[test]
    fn bug_format_count_large_precision_loss() {
        // 2^24 + 1 = 16777217，as f32 会变成 16777216.0
        let r = format_count(16_777_217);
        // 16777217 / 1e6 = 16.777217，应显示 "16.8M"，但 as f32 可能丢精度
        // 关键：不应显示为 "16.8M" 当实际是 16777217（不是 16777216）
        // 这里验证至少不 panic 且包含 M
        assert!(r.contains("M"), "应包含 M: {}", r);
    }

    /// format_count 单调性不变量：n 增大时，规范化值不应"变小"
    #[test]
    fn format_count_monotonic_at_boundary() {
        let r_below = format_count(999_999);
        let r_at = format_count(1_000_000);
        // 999_999 < 1_000_000，显示的数值不应让前者看起来更大
        // "1000K" vs "1.0M"：1000 > 1.0，违反单调性
        let below_val: f64 = r_below
            .trim_end_matches("K")
            .trim_end_matches("M")
            .parse()
            .unwrap_or(0.0);
        let at_val: f64 = r_at
            .trim_end_matches("K")
            .trim_end_matches("M")
            .parse()
            .unwrap_or(0.0);
        let below_m = if r_below.contains("M") {
            below_val
        } else {
            below_val / 1000.0
        };
        let at_m = if r_at.contains("M") {
            at_val
        } else {
            at_val / 1000.0
        };
        assert!(
            below_m <= at_m,
            "BUG: 单调性违反 — {} ('{}' = {}M) > {} ('{}' = {}M)",
            999_999,
            r_below,
            below_m,
            1_000_000,
            r_at,
            at_m
        );
    }

    /// bug猎杀：DatasetProfile 的零值
    #[test]
    fn dataset_profile_zero_values() {
        let dp = DatasetProfile {
            vector_count: 0,
            dimensions: 0,
            avg_query_latency_us: 0.0,
            target_recall: 0.0,
            filter_selectivity: 0.0,
            growth_rate: 0,
            has_ssd: false,
            memory_mb: 0,
        };
        assert_eq!(dp.vector_count, 0);
        assert_eq!(dp.dimensions, 0);
    }

    /// bug猎杀：GPTunerStats 的空 HashMap
    #[test]
    fn gptuner_stats_empty_params() {
        let stats = GPTunerStats {
            recommendation_count: 0,
            initialized: false,
            best_params: HashMap::new(),
            last_confidence: 0.0,
        };
        assert!(stats.best_params.is_empty());
    }
}
