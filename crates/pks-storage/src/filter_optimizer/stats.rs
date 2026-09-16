//! 过滤统计与自适应策略 (Filter Statistics & Adaptive Strategy)
//!
//! 包含 FilterStats、FilterStrategy、select_strategy、
//! estimate_selectivity、order_by_selectivity。

use serde::{Deserialize, Serialize};

use crate::zone_map::ZoneMap;

use super::conditions::{FilterCondition, FilterGroup};
use super::context::TableFilterContext;

// ========================================================================
// 过滤统计 (Filter Statistics)
// ========================================================================

/// 过滤统计 — 记录每级的剪枝效率
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilterStats {
    /// 总块数
    pub total_blocks: usize,
    /// Aeris 过滤后剩余块数
    pub after_aeris: usize,
    /// ZoneMap 过滤后剩余块数
    pub after_zone_map: usize,
    /// Bloom 过滤后剩余块数
    pub after_bloom: usize,
    /// 最终候选块数
    pub final_candidates: usize,
    /// 每级过滤耗时 (μs)
    pub aeris_time_us: u64,
    pub zone_map_time_us: u64,
    pub bloom_time_us: u64,
    /// 已处理的查询次数
    pub queries_processed: u64,
}

impl FilterStats {
    /// 总体剪枝率
    pub fn pruning_rate(&self) -> f64 {
        if self.total_blocks == 0 {
            return 0.0;
        }
        (1.0 - self.final_candidates as f64 / self.total_blocks as f64).clamp(0.0, 1.0)
    }

    /// Aeris 剪枝贡献
    pub fn aeris_contribution(&self) -> f64 {
        if self.total_blocks == 0 {
            return 0.0;
        }
        (self.total_blocks - self.after_aeris) as f64 / self.total_blocks as f64
    }
}

// ========================================================================
// 自适应策略选择 (Adaptive Strategy Selection)
// ========================================================================

/// 过滤策略
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum FilterStrategy {
    /// 四级全开: Aeris → ZoneMap → Bloom → Scalar
    FullCascade,
    /// 范围优先: Aeris → ZoneMap（无等值条件时）
    RangeOnly,
    /// 等值优先: Bloom → ZoneMap（无范围条件时）
    EqualityOnly,
    /// 仅 ZoneMap（条件少且数据量小时）
    ZoneMapOnly,
    /// 全扫描（无可用索引时）
    FullScan,
}

/// 根据条件组自动选择最优策略
pub fn select_strategy(conditions: &FilterGroup, ctx: &TableFilterContext) -> FilterStrategy {
    if conditions.conditions.is_empty() {
        return FilterStrategy::FullScan;
    }

    let has_aeris = conditions
        .conditions
        .iter()
        .any(|c| c.is_range() && ctx.aeris_filters.contains_key(c.field()));
    // H62 修复：之前用 block_metas.first() 只检查第一个块是否有 Bloom/ZoneMap，
    // 导致其他块有索引时被错误判定为 FullScan。改为遍历任意块。
    // 审计 AUDIT-2026-08-10-BATCH4-3.3 复核：:92-98 已按 `b.has_field(c.field())`
    // 做字段级验证（非仅 bloom 存在），审计项不成立；行号锚定按当前树重标。
    let has_bloom = conditions.conditions.iter().any(|c| {
        c.is_equality()
            && ctx
                .block_metas
                .iter()
                .any(|m| m.bloom.as_ref().is_some_and(|b| b.has_field(c.field())))
    });
    let has_zone_map = conditions.conditions.iter().any(|c| {
        ctx.block_metas
            .iter()
            .any(|m| m.zone_maps.contains_key(c.field()))
    });

    match (has_aeris, has_bloom, has_zone_map) {
        (true, true, _) => FilterStrategy::FullCascade,
        (true, false, _) => FilterStrategy::RangeOnly,
        (false, true, _) => FilterStrategy::EqualityOnly,
        (false, false, true) => FilterStrategy::ZoneMapOnly,
        _ => FilterStrategy::FullScan,
    }
}

// ========================================================================
// 选择性估计 (Selectivity Estimation)
// ========================================================================

/// 估计条件的选择性（0.0 = 无匹配, 1.0 = 全匹配）
///
/// 基于简单启发式：
///   - 范围条件: 假设均匀分布，估算 (high-low) / (max-min)
///   - 等值条件: 1 / distinct_count（如果知道）或默认 0.1
///   - Contains: 默认 0.3
pub fn estimate_selectivity(cond: &FilterCondition, zone_map: Option<&ZoneMap>) -> f64 {
    match cond {
        FilterCondition::Eq { .. } => {
            if let Some(zm) = zone_map {
                if zm.distinct_count > 0 {
                    1.0 / zm.distinct_count as f64
                } else {
                    0.1
                }
            } else {
                0.1
            }
        }
        FilterCondition::Between { low, high, .. } => {
            if let (Some(zm), Some(lo), Some(hi)) = (zone_map, low.as_f64(), high.as_f64()) {
                if lo > hi {
                    return 0.0;
                }
                let (min, max) = (
                    zm.min.as_f64().unwrap_or(0.0),
                    zm.max.as_f64().unwrap_or(1.0),
                );
                let range = max - min;
                if range > 0.0 {
                    ((hi - lo) / range).clamp(0.01, 1.0)
                } else {
                    1.0
                }
            } else {
                0.3
            }
        }
        FilterCondition::Gt { .. } | FilterCondition::Gte { .. } => 0.4,
        FilterCondition::Lt { .. } | FilterCondition::Lte { .. } => 0.4,
        FilterCondition::Contains { .. } => 0.3,
    }
}

/// 按选择性排序条件（低选择性优先，尽早剪枝）
pub fn order_by_selectivity(
    conditions: &[FilterCondition],
    ctx: &TableFilterContext,
) -> Vec<usize> {
    let mut indexed: Vec<(usize, f64)> = conditions
        .iter()
        .enumerate()
        .map(|(i, cond)| {
            // H62 一致性修复：不能只用 block_metas.first()——第一个块可能没建该字段
            // 的 ZoneMap（例如刚 rotate 的空块），但后续块有。遍历找到第一个含该字段
            // ZoneMap 的块，否则排序退化为默认启发式导致剪枝次序次优。
            let zm = ctx
                .block_metas
                .iter()
                .find_map(|m| m.zone_maps.get(cond.field()));
            (i, estimate_selectivity(cond, zm))
        })
        .collect();
    indexed.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    indexed.into_iter().map(|(i, _)| i).collect()
}

#[cfg(test)]
mod stats_strategy_tests {
    use super::*;
    use crate::filter_optimizer::conditions::FilterCondition;
    use crate::filter_optimizer::context::TableFilterContext;
    use pks_common::column_value::ColumnValue as CV;

    fn group(conds: Vec<FilterCondition>) -> FilterGroup {
        FilterGroup { conditions: conds }
    }

    fn eq(field: &str, v: i64) -> FilterCondition {
        FilterCondition::Eq { field: field.into(), value: CV::I64(v) }
    }

    fn gt(field: &str, v: i64) -> FilterCondition {
        FilterCondition::Gt { field: field.into(), value: CV::I64(v) }
    }

    fn zm(min: i64, max: i64, distinct: usize) -> ZoneMap {
        ZoneMap {
            min: CV::I64(min),
            max: CV::I64(max),
            null_count: 0,
            distinct_count: distinct,
        }
    }

    // ── FilterStats ──

    #[test]
    fn filter_stats_pruning_rate_bounds() {
        let mut s = FilterStats::default();
        assert_eq!(s.pruning_rate(), 0.0, "零块防除零");
        s.total_blocks = 100;
        s.final_candidates = 25;
        assert!((s.pruning_rate() - 0.75).abs() < 1e-9);
        // clamp 下界：候选超总块（异常态）时 1-ratio 为负，钳到 0.0
        s.final_candidates = 200;
        assert_eq!(s.pruning_rate(), 0.0);
        // 全剪：候选 0 → 1.0
        s.final_candidates = 0;
        assert_eq!(s.pruning_rate(), 1.0);
    }

    #[test]
    fn filter_stats_aeris_contribution() {
        let mut s = FilterStats::default();
        assert_eq!(s.aeris_contribution(), 0.0);
        s.total_blocks = 100;
        s.after_aeris = 60;
        assert!((s.aeris_contribution() - 0.4).abs() < 1e-9);
    }

    // ── select_strategy ──

    #[test]
    fn strategy_empty_conditions_full_scan() {
        let ctx = TableFilterContext::new(2);
        assert_eq!(select_strategy(&group(vec![]), &ctx), FilterStrategy::FullScan);
    }

    #[test]
    fn strategy_no_indexes_full_scan() {
        let mut ctx = TableFilterContext::new(2);
        let _ = &mut ctx;
        let conds = group(vec![eq("a", 1), gt("b", 5)]);
        assert_eq!(select_strategy(&conds, &ctx), FilterStrategy::FullScan);
    }

    #[test]
    fn strategy_zone_map_only() {
        let mut ctx = TableFilterContext::new(2);
        ctx.set_block_zone_map(0, "a", zm(0, 100, 10));
        let conds = group(vec![eq("a", 5)]);
        assert_eq!(select_strategy(&conds, &ctx), FilterStrategy::ZoneMapOnly);
    }

    #[test]
    fn strategy_range_only_with_aeris() {
        let mut ctx = TableFilterContext::new(2);
        ctx.set_aeris("b", crate::aeris_filter::AerisFilter::new());
        let conds = group(vec![gt("b", 5)]);
        assert_eq!(select_strategy(&conds, &ctx), FilterStrategy::RangeOnly);
    }

    #[test]
    fn strategy_full_cascade_aeris_plus_bloom() {
        use pks_bitcask::bloom::FieldBloomFilters;
        let mut ctx = TableFilterContext::new(2);
        ctx.set_aeris("b", crate::aeris_filter::AerisFilter::new());
        let mut bloom = FieldBloomFilters::new();
        bloom.insert("a", "5", 10);
        ctx.set_block_bloom(0, bloom);
        let conds = group(vec![eq("a", 5), gt("b", 1)]);
        assert_eq!(select_strategy(&conds, &ctx), FilterStrategy::FullCascade);
    }

    #[test]
    fn strategy_equality_only_bloom_without_aeris() {
        use pks_bitcask::bloom::FieldBloomFilters;
        let mut ctx = TableFilterContext::new(2);
        let mut bloom = FieldBloomFilters::new();
        bloom.insert("a", "5", 10);
        ctx.set_block_bloom(0, bloom);
        let conds = group(vec![eq("a", 5)]);
        assert_eq!(select_strategy(&conds, &ctx), FilterStrategy::EqualityOnly);
    }

    // ── estimate_selectivity ──

    #[test]
    fn selectivity_eq_with_distinct() {
        let c = eq("a", 1);
        let z = zm(0, 100, 10);
        assert!((estimate_selectivity(&c, Some(&z)) - 0.1).abs() < 1e-9);
        // distinct=0 → 默认 0.1
        let z0 = zm(0, 100, 0);
        assert!((estimate_selectivity(&c, Some(&z0)) - 0.1).abs() < 1e-9);
        // 无 ZoneMap → 默认 0.1
        assert!((estimate_selectivity(&c, None) - 0.1).abs() < 1e-9);
    }

    #[test]
    fn selectivity_between_ratio() {
        let c = FilterCondition::Between {
            field: "v".into(),
            low: CV::I64(25),
            high: CV::I64(75),
        };
        let z = zm(0, 100, 0);
        // (75-25)/(100-0) = 0.5
        assert!((estimate_selectivity(&c, Some(&z)) - 0.5).abs() < 1e-9);
        // 反向区间 → 0
        let rev = FilterCondition::Between {
            field: "v".into(),
            low: CV::I64(80),
            high: CV::I64(20),
        };
        assert_eq!(estimate_selectivity(&rev, Some(&z)), 0.0);
        // 全区间 clamp 上界 1.0
        let full = FilterCondition::Between {
            field: "v".into(),
            low: CV::I64(0),
            high: CV::I64(100),
        };
        assert_eq!(estimate_selectivity(&full, Some(&z)), 1.0);
    }

    #[test]
    fn selectivity_heuristic_constants() {
        assert_eq!(estimate_selectivity(&gt("a", 1), None), 0.4);
        assert_eq!(estimate_selectivity(&FilterCondition::Lte { field: "a".into(), value: CV::I64(1) }, None), 0.4);
        assert_eq!(
            estimate_selectivity(&FilterCondition::Contains { field: "s".into(), pattern: "x".into() }, None),
            0.3
        );
    }

    // ── order_by_selectivity ──

    #[test]
    fn order_by_selectivity_low_first() {
        let mut ctx = TableFilterContext::new(1);
        ctx.set_block_zone_map(0, "sel", zm(0, 100, 0));
        // 高选择性(0.01 下限 clamp): between 窄区间；低选择性: gt(0.4)
        let narrow = FilterCondition::Between {
            field: "sel".into(),
            low: CV::I64(10),
            high: CV::I64(11),
        };
        let wide = gt("other", 5);
        let order = order_by_selectivity(&[wide.clone(), narrow.clone()], &ctx);
        assert_eq!(order, vec![1, 0], "窄区间(低选择性值)优先剪枝");
    }
}
