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
        zm: &crate::zone_map::ZoneMap,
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

#[cfg(test)]
mod optimizer_pipeline_tests {
    use super::*;
    use crate::columnar_store::ColumnValue as CV;
    use crate::zone_map::ZoneMap;

    /// 4 块 × id 列 zone map：块 i 覆盖 [i*100, i*100+99]
    fn ctx_4blocks() -> TableFilterContext {
        let mut ctx = TableFilterContext::new(4);
        for i in 0..4 {
            ctx.block_metas[i].zone_maps.insert(
                "id".to_string(),
                ZoneMap {
                    min: CV::I64((i * 100) as i64),
                    max: CV::I64((i * 100 + 99) as i64),
                    null_count: 0,
                    distinct_count: 100,
                },
            );
        }
        ctx
    }

    fn gte(field: &str, v: i64) -> FilterCondition {
        FilterCondition::Gte {
            field: field.into(),
            value: CV::I64(v),
        }
    }

    fn eq(field: &str, v: i64) -> FilterCondition {
        FilterCondition::Eq {
            field: field.into(),
            value: CV::I64(v),
        }
    }

    #[test]
    fn empty_conditions_return_all_blocks() {
        let mut opt = FilterOptimizer::new();
        let ctx = TableFilterContext::new(5);
        let (cands, stats) = opt.filter(&FilterGroup::new(), &ctx);
        assert_eq!(cands, vec![0, 1, 2, 3, 4], "无条件全候选");
        assert_eq!(stats.final_candidates, 5);
    }

    #[test]
    fn zero_blocks_short_circuit() {
        let mut opt = FilterOptimizer::new();
        let ctx = TableFilterContext::new(0);
        let (cands, _) = opt.filter(&FilterGroup::eq("id", CV::I64(1)), &ctx);
        assert!(cands.is_empty());
    }

    #[test]
    fn range_condition_prunes_by_zone_map() {
        // id >= 250 → 只块 3 覆盖（[300,399]）与块 2 部分（[200,299]）
        let mut opt = FilterOptimizer::new();
        let ctx = ctx_4blocks();
        let group = FilterGroup::eq("id", CV::I64(250)).and(gte("id", 250));
        let (cands, stats) = opt.filter(&group, &ctx);
        assert!(cands.contains(&2), "块 2 [200,299] 含 250: {cands:?}");
        assert!(!cands.contains(&0) && !cands.contains(&1), "块 0/1 被剪: {cands:?}");
        assert!(stats.final_candidates <= 4);
    }

    #[test]
    fn equality_on_unknown_field_keeps_all() {
        // 未知字段无 zone map → 不剪枝（保守全候选）
        let mut opt = FilterOptimizer::new();
        let ctx = ctx_4blocks();
        let (cands, _) = opt.filter(&FilterGroup::eq("ghost", CV::I64(1)), &ctx);
        assert_eq!(cands.len(), 4, "未知字段保守保留");
    }

    #[test]
    fn stats_and_reset_lifecycle() {
        let mut opt = FilterOptimizer::new();
        let ctx = ctx_4blocks();
        let group = FilterGroup::eq("id", CV::I64(50)).and(eq("id", 50));
        let _ = opt.filter(&group, &ctx);
        // stats 可读（total_blocks 记账）
        assert_eq!(opt.stats().total_blocks, 4);
        opt.reset_stats();
        // 复位后 query_count 清零（下一次 filter 重新计数）
        let _ = opt.filter(&group, &ctx);
    }

    // ── 第十三批（R24）：全比较符 zone map + Bloom 层 + Aeris 层 + Default ──

    use crate::aeris_filter::AerisFilter;
    use pks_bitcask::bloom::FieldBloomFilters;

    fn gt(field: &str, v: i64) -> FilterCondition {
        FilterCondition::Gt {
            field: field.into(),
            value: CV::I64(v),
        }
    }
    fn lt(field: &str, v: i64) -> FilterCondition {
        FilterCondition::Lt {
            field: field.into(),
            value: CV::I64(v),
        }
    }
    fn between(field: &str, lo: i64, hi: i64) -> FilterCondition {
        FilterCondition::Between {
            field: field.into(),
            low: CV::I64(lo),
            high: CV::I64(hi),
        }
    }
    fn contains(field: &str, pat: &str) -> FilterCondition {
        FilterCondition::Contains {
            field: field.into(),
            pattern: pat.into(),
        }
    }
    fn eq_str(field: &str, s: &str) -> FilterCondition {
        FilterCondition::Eq {
            field: field.into(),
            value: CV::Str(s.into()),
        }
    }

    /// zone map 全比较符臂：Gt/Lt/Between（191-219）与 Contains 放行（220）。
    #[test]
    fn r24_zone_map_all_comparison_arms() {
        let mut opt = FilterOptimizer::new();
        let ctx = ctx_4blocks();
        // Gt: max > 250 → 块 2 [200,299]、块 3 [300,399]
        let (c, _) = opt.filter(&FilterGroup::new().and(gt("id", 250)), &ctx);
        assert_eq!(c, vec![2, 3], "Gt 臂: {c:?}");
        // Lt: min < 150 → 块 0、块 1
        let (c, _) = opt.filter(&FilterGroup::new().and(lt("id", 150)), &ctx);
        assert_eq!(c, vec![0, 1], "Lt 臂: {c:?}");
        // Between: 与 [150,250] 相交 → 块 1/2/3
        let (c, _) = opt.filter(&FilterGroup::new().and(between("id", 150, 250)), &ctx);
        assert!(c.contains(&1) && c.contains(&2), "Between 臂: {c:?}");
        assert!(!c.contains(&0), "块 0 [0,99] 与 [150,250] 不相交");
        // Contains：zone map 无法判断 → 保守全放行
        let (c, _) = opt.filter(&FilterGroup::new().and(contains("name", "x")), &ctx);
        assert_eq!(c.len(), 4, "Contains 臂应全放行");
    }

    /// Bloom 层（225-251）：等值串命中不排除 / 未命中排除 / 无 bloom 放行。
    #[test]
    fn r24_bloom_layer_arms() {
        let mut ctx = TableFilterContext::new(4);
        let mut bf = FieldBloomFilters::new();
        bf.insert("name", "alice", 8);
        ctx.block_metas[1].bloom = Some(bf);
        let mut opt = FilterOptimizer::new();

        let (c, _) = opt.filter(&FilterGroup::new().and(eq_str("name", "ghost")), &ctx);
        assert!(!c.contains(&1), "bloom 未命中应排除块 1: {c:?}");
        assert_eq!(c.len(), 3);
        let (c, _) = opt.filter(&FilterGroup::new().and(eq_str("name", "alice")), &ctx);
        assert_eq!(c.len(), 4, "bloom 命中应放行");
    }

    /// Aeris 层（125-149）：范围条件查空 aeris → 全排除；非范围条件 continue。
    #[test]
    fn r24_aeris_layer_arms() {
        let mut ctx = TableFilterContext::new(2);
        ctx.set_aeris("id", AerisFilter::new());
        let mut opt = FilterOptimizer::new();
        let group = FilterGroup::new()
            .and(gt("id", 1))
            .and(eq("ghost", 1));
        let (c, _) = opt.filter(&group, &ctx);
        assert!(c.is_empty(), "空 aeris 对范围条件应全排除: {c:?}");
    }

    /// Default 构造（266-268）。
    #[test]
    fn r24_optimizer_default() {
        let mut opt = FilterOptimizer::default();
        let (c, _) = opt.filter(&FilterGroup::eq("id", CV::I64(1)), &TableFilterContext::new(1));
        assert_eq!(c, vec![0]);
    }
}
