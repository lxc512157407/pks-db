//! Filter Optimizer — 核心过滤管线
//!
//! 四级瀑布式过滤:
//!   全部块 → [L1 Aeris] → [L2 ZoneMap] → [L3 Bloom] → 候选块
//!
//! 自适应策略：根据条件类型跳过不适用的级别。

use super::conditions::{FilterCondition, FilterGroup};
use super::context::TableFilterContext;
use super::stats::{FilterStats, FilterStrategy, order_by_selectivity, select_strategy};

/// 过滤优化器 — 四级瀑布式过滤
///
/// 管线：
///   全部块 → [L1 Aeris] → [L2 ZoneMap] → [L3 Bloom] → 候选块
///
/// 每级输入是上一级的输出，越过滤块越少。
/// 自适应策略：根据条件类型跳过不适用的级别。
pub struct FilterOptimizer {
    /// 过滤统计
    stats: FilterStats,
    /// 已处理查询次数（用于自适应调整）
    query_count: u64,
}

impl FilterOptimizer {
    pub fn new() -> Self {
        FilterOptimizer {
            stats: FilterStats::default(),
            query_count: 0,
        }
    }

    /// 执行过滤管线
    ///
    /// 输入: 条件组 + 表过滤上下文
    /// 输出: 候选块索引列表 + 统计
    pub fn filter(
        &mut self,
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> (Vec<usize>, FilterStats) {
        let total = ctx.num_blocks;
        if total == 0 || conditions.conditions.is_empty() {
            let stats = FilterStats {
                total_blocks: total,
                final_candidates: total,
                ..Default::default()
            };
            return ((0..total).collect(), stats);
        }

        let strategy = select_strategy(conditions, ctx);

        // 初始候选 = 全部块
        let mut candidates: Vec<usize> = (0..total).collect();
        let mut stats = FilterStats {
            total_blocks: total,
            ..Default::default()
        };

        // 按选择性排序条件
        let ordered = order_by_selectivity(&conditions.conditions, ctx);

        // ── L1: Aeris Filter（范围预测）──
        if matches!(
            strategy,
            FilterStrategy::FullCascade | FilterStrategy::RangeOnly
        ) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| self.pass_aeris(block_idx, &ordered, conditions, ctx));

            stats.aeris_time_us = start.elapsed().as_micros() as u64;
            stats.after_aeris = candidates.len();
        } else {
            stats.after_aeris = candidates.len();
        }

        // ── L2: ZoneMap（min/max 剪枝）──
        if matches!(
            strategy,
            FilterStrategy::FullCascade
                | FilterStrategy::RangeOnly
                | FilterStrategy::EqualityOnly
                | FilterStrategy::ZoneMapOnly
        ) {
            let start = std::time::Instant::now();

            candidates
                .retain(|&block_idx| self.pass_zone_map(block_idx, &ordered, conditions, ctx));

            stats.zone_map_time_us = start.elapsed().as_micros() as u64;
            stats.after_zone_map = candidates.len();
        } else {
            stats.after_zone_map = candidates.len();
        }

        // ── L3: Bloom Filter（等值预判）──
        if matches!(
            strategy,
            FilterStrategy::FullCascade | FilterStrategy::EqualityOnly
        ) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| self.pass_bloom(block_idx, &ordered, conditions, ctx));

            stats.bloom_time_us = start.elapsed().as_micros() as u64;
            stats.after_bloom = candidates.len();
        } else {
            stats.after_bloom = candidates.len();
        }

        stats.final_candidates = candidates.len();
        stats.queries_processed = self.query_count + 1;

        // 更新累计统计
        self.query_count += 1;
        self.stats = stats.clone();

        (candidates, stats)
    }

    /// L1: Aeris 过滤 — 范围条件预测候选块
    fn pass_aeris(
        &self,
        block_idx: usize,
        ordered: &[usize],
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> bool {
        for &cond_idx in ordered {
            let cond = &conditions.conditions[cond_idx];
            if !cond.is_range() {
                continue;
            }

            if let Some(range) = cond.numeric_range() {
                let field = cond.field();
                if let Some(aeris) = ctx.aeris_filters.get(field) {
                    let predicted = aeris.query_range(range.0, range.1);
                    if !predicted.contains(&block_idx) {
                        return false; // Aeris 排除
                    }
                }
            }
        }
        true
    }

    /// L2: ZoneMap 过滤 — 检查块的 min/max 是否满足条件
    fn pass_zone_map(
        &self,
        block_idx: usize,
        _ordered: &[usize],
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> bool {
        // BugHunt-R2 FIX (BUG-18): block_idx 可能超出 block_metas 范围
        let meta = match ctx.block_metas.get(block_idx) {
            Some(m) => m,
            None => return false, // 索引越界，安全降级
        };

        for cond in &conditions.conditions {
            let field = cond.field();
            if let Some(zm) = meta.zone_maps.get(field)
                && !self.check_zone_map(cond, zm)
            {
                return false;
            }
        }
        true
    }

    /// 检查单个 ZoneMap 是否满足条件
    /// 审计 AUDIT-2026-08-10-BATCH4-2.4：check_zone_map 未利用 null_count
    /// 状态：⚠️ 已确认（微优化，非阻塞）
    /// 原因：Between 条件调用 `zm.overlaps_range`，未检查 `zm.null_count`。
    ///       若块全为 null，overlaps_range 可能返回 true（range 重叠），
    ///       导致后续精确扫描浪费。
    /// 修复方向：可增加 `if zm.null_count == zm.distinct_count + zm.null_count { return false; }`，
    ///       但 null_count 为全块比例，非绝对零值，优化收益有限。
    fn check_zone_map(
        &self,
        cond: &FilterCondition,
        zm: &crate::storage::zone_map::ZoneMap,
    ) -> bool {
        match cond {
            FilterCondition::Eq { value, .. } => zm.may_contain(value),
            FilterCondition::Gt { value, .. } => {
                if let (Some(v), Some(max)) = (value.as_f64(), zm.max.as_f64()) {
                    max > v
                } else {
                    true
                }
            }
            FilterCondition::Gte { value, .. } => {
                if let (Some(v), Some(max)) = (value.as_f64(), zm.max.as_f64()) {
                    max >= v
                } else {
                    true
                }
            }
            FilterCondition::Lt { value, .. } => {
                if let (Some(v), Some(min)) = (value.as_f64(), zm.min.as_f64()) {
                    min < v
                } else {
                    true
                }
            }
            FilterCondition::Lte { value, .. } => {
                if let (Some(v), Some(min)) = (value.as_f64(), zm.min.as_f64()) {
                    min <= v
                } else {
                    true
                }
            }
            FilterCondition::Between { low, high, .. } => zm.overlaps_range(low, high),
            _ => true, // Contains 条件无法用 ZoneMap 判断
        }
    }

    /// L3: Bloom Filter 过滤 — 等值条件预判
    fn pass_bloom(
        &self,
        block_idx: usize,
        _ordered: &[usize],
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> bool {
        // BugHunt-R2 FIX (BUG-18): block_idx 可能超出 block_metas 范围
        let meta = match ctx.block_metas.get(block_idx) {
            Some(m) => m,
            None => return false, // 索引越界，安全降级排除（与 pass_zone_map 一致）
        };
        let bloom = match &meta.bloom {
            Some(b) => b,
            None => return true, // 无 Bloom → 放行
        };

        for cond in &conditions.conditions {
            if let Some(value_str) = cond.equality_str() {
                let field = cond.field();
                if bloom.has_field(field) && !bloom.might_contain(field, value_str) {
                    return false; // Bloom 排除
                }
            }
        }
        true
    }

    /// 获取累计统计
    pub fn stats(&self) -> &FilterStats {
        &self.stats
    }

    /// 重置统计
    pub fn reset_stats(&mut self) {
        self.stats = FilterStats::default();
        self.query_count = 0;
    }
}

impl Default for FilterOptimizer {
    fn default() -> Self {
        Self::new()
    }
}
