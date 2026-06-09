/// Filter Optimizer — 四级自适应过滤管线
///
/// 设计创意：
///   1. 四级瀑布式过滤 (Cascade Filtering)：
///      L1 Aeris(范围预测) → L2 ZoneMap(min/max) → L3 Bloom(等值) → L4 Scalar(精确)
///      每一级都可能跳过大量不满足条件的块，越早剪枝越好
///   2. 自适应策略选择 (Adaptive Strategy)：
///      分析查询条件类型，自动选择最优过滤级组合
///      - 纯范围查询 → Aeris + ZoneMap
///      - 纯等值查询 → Bloom + ZoneMap
///      - 混合查询 → 四级全开
///   3. 选择性估计 (Selectivity Estimation)：
///      基于历史查询统计估计每条条件的选择性
///      选择性低的条件优先执行（尽早剪枝）
///   4. 过滤统计反馈 (Filter Stats Feedback)：
///      记录每级过滤的通过率，用于自适应调整策略
///
/// 与现有模块的关系：
///   - aeris_filter.rs: AerisFilter 范围预测
///   - bloom.rs: FieldBloomFilters 等值过滤
///   - columnar_store.rs: ZoneMap 列级统计
///   - pax_backend.rs: PaxBlock 块级扫描
///
/// DSQP 集成:
///   {"operation": "select", "table": "users", "filters": {"users": {"age": {"$gt": 25}, "name": "Alice"}}}
///   → FilterOptimizer 自动选择 Aeris(age>25) → ZoneMap(age) → Bloom(name=Alice) 管线

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::aeris_filter::AerisFilter;
use super::bloom::FieldBloomFilters;
use super::columnar_store::{ColumnValue, ZoneMap};

// ========================================================================
// 过滤条件 (Filter Conditions)
// ========================================================================

/// 单个过滤条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FilterCondition {
    /// 等值查询: field = value
    Eq { field: String, value: ColumnValue },
    /// 范围查询: field > low
    Gt { field: String, value: ColumnValue },
    /// 范围查询: field >= low
    Gte { field: String, value: ColumnValue },
    /// 范围查询: field < high
    Lt { field: String, value: ColumnValue },
    /// 范围查询: field <= high
    Lte { field: String, value: ColumnValue },
    /// 范围查询: field BETWEEN low AND high
    Between { field: String, low: ColumnValue, high: ColumnValue },
    /// 字符串包含: field LIKE '%pattern%'
    Contains { field: String, pattern: String },
}

impl FilterCondition {
    /// 获取字段名
    pub fn field(&self) -> &str {
        match self {
            FilterCondition::Eq { field, .. } => field,
            FilterCondition::Gt { field, .. } => field,
            FilterCondition::Gte { field, .. } => field,
            FilterCondition::Lt { field, .. } => field,
            FilterCondition::Lte { field, .. } => field,
            FilterCondition::Between { field, .. } => field,
            FilterCondition::Contains { field, .. } => field,
        }
    }

    /// 是否为范围条件
    pub fn is_range(&self) -> bool {
        matches!(
            self,
            FilterCondition::Gt { .. }
                | FilterCondition::Gte { .. }
                | FilterCondition::Lt { .. }
                | FilterCondition::Lte { .. }
                | FilterCondition::Between { .. }
        )
    }

    /// 是否为等值条件
    pub fn is_equality(&self) -> bool {
        matches!(self, FilterCondition::Eq { .. })
    }

    /// 提取数值范围（用于 Aeris/ZoneMap）
    pub fn numeric_range(&self) -> Option<(i64, i64)> {
        match self {
            FilterCondition::Gt { value, .. } => value.as_i64().map(|v| (v + 1, i64::MAX)),
            FilterCondition::Gte { value, .. } => value.as_i64().map(|v| (v, i64::MAX)),
            FilterCondition::Lt { value, .. } => value.as_i64().map(|v| (i64::MIN, v - 1)),
            FilterCondition::Lte { value, .. } => value.as_i64().map(|v| (i64::MIN, v)),
            FilterCondition::Between { low, high, .. } => {
                let lo = low.as_i64().or_else(|| low.as_f64().map(|f| f as i64))?;
                let hi = high.as_i64().or_else(|| high.as_f64().map(|f| f as i64))?;
                Some((lo, hi))
            }
            _ => None,
        }
    }

    /// 提取等值（用于 Bloom Filter）
    pub fn equality_value(&self) -> Option<&ColumnValue> {
        match self {
            FilterCondition::Eq { value, .. } => Some(value),
            _ => None,
        }
    }

    /// 提取字符串等值
    pub fn equality_str(&self) -> Option<&str> {
        match self {
            FilterCondition::Eq { value, .. } => value.as_str(),
            _ => None,
        }
    }
}

/// 过滤条件组（AND 语义）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilterGroup {
    pub conditions: Vec<FilterCondition>,
}

impl FilterGroup {
    pub fn new() -> Self {
        FilterGroup { conditions: Vec::new() }
    }

    pub fn eq(field: impl Into<String>, value: ColumnValue) -> Self {
        FilterGroup {
            conditions: vec![FilterCondition::Eq { field: field.into(), value }],
        }
    }

    pub fn and(mut self, cond: FilterCondition) -> Self {
        self.conditions.push(cond);
        self
    }

    /// 按字段分组条件
    pub fn group_by_field(&self) -> HashMap<&str, Vec<&FilterCondition>> {
        let mut groups: HashMap<&str, Vec<&FilterCondition>> = HashMap::new();
        for cond in &self.conditions {
            groups.entry(cond.field()).or_default().push(cond);
        }
        groups
    }
}

// ========================================================================
// 块过滤上下文 (Block Filter Context)
// ========================================================================

/// 每个块级别的过滤元数据
#[derive(Debug, Clone)]
pub struct BlockFilterMeta {
    /// 块索引
    pub block_idx: usize,
    /// 每列的 ZoneMap
    pub zone_maps: HashMap<String, ZoneMap>,
    /// Bloom Filter 集合
    pub bloom: Option<FieldBloomFilters>,
}

/// 表级别的过滤上下文
pub struct TableFilterContext {
    /// Aeris Filter（用于范围预测，按字段）
    pub aeris_filters: HashMap<String, AerisFilter>,
    /// 块级元数据
    pub block_metas: Vec<BlockFilterMeta>,
    /// 总块数
    pub num_blocks: usize,
}

impl TableFilterContext {
    pub fn new(num_blocks: usize) -> Self {
        TableFilterContext {
            aeris_filters: HashMap::new(),
            block_metas: (0..num_blocks)
                .map(|i| BlockFilterMeta {
                    block_idx: i,
                    zone_maps: HashMap::new(),
                    bloom: None,
                })
                .collect(),
            num_blocks,
        }
    }

    /// 设置 Aeris Filter（按字段）
    pub fn set_aeris(&mut self, field: impl Into<String>, filter: AerisFilter) {
        self.aeris_filters.insert(field.into(), filter);
    }

    /// 设置块 ZoneMap
    pub fn set_block_zone_map(&mut self, block_idx: usize, field: impl Into<String>, zm: ZoneMap) {
        if block_idx < self.block_metas.len() {
            self.block_metas[block_idx].zone_maps.insert(field.into(), zm);
        }
    }

    /// 设置块 Bloom Filter
    pub fn set_block_bloom(&mut self, block_idx: usize, bloom: FieldBloomFilters) {
        if block_idx < self.block_metas.len() {
            self.block_metas[block_idx].bloom = Some(bloom);
        }
    }
}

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
        1.0 - self.final_candidates as f64 / self.total_blocks as f64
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

    let has_aeris = conditions.conditions.iter().any(|c| {
        c.is_range() && ctx.aeris_filters.contains_key(c.field())
    });
    let has_bloom = conditions.conditions.iter().any(|c| {
        c.is_equality() && ctx.block_metas.first().and_then(|m| m.bloom.as_ref())
            .map(|b| b.has_field(c.field())).unwrap_or(false)
    });
    let has_zone_map = conditions.conditions.iter().any(|c| {
        ctx.block_metas.first().map(|m| m.zone_maps.contains_key(c.field())).unwrap_or(false)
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
            // 等值选择性 ≈ 1 / distinct_count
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
                let (min, max) = (zm.min.as_f64().unwrap_or(0.0), zm.max.as_f64().unwrap_or(1.0));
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
pub fn order_by_selectivity(conditions: &[FilterCondition], ctx: &TableFilterContext) -> Vec<usize> {
    let mut indexed: Vec<(usize, f64)> = conditions
        .iter()
        .enumerate()
        .map(|(i, cond)| {
            let zm = ctx.block_metas.first()
                .and_then(|m| m.zone_maps.get(cond.field()));
            (i, estimate_selectivity(cond, zm))
        })
        .collect();
    indexed.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    indexed.into_iter().map(|(i, _)| i).collect()
}

// ========================================================================
// Filter Optimizer — 核心过滤管线
// ========================================================================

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
        if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::RangeOnly) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| {
                self.pass_aeris(block_idx, &ordered, conditions, ctx)
            });

            stats.aeris_time_us = start.elapsed().as_micros() as u64;
            stats.after_aeris = candidates.len();
        } else {
            stats.after_aeris = candidates.len();
        }

        // ── L2: ZoneMap（min/max 剪枝）──
        if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::RangeOnly | FilterStrategy::EqualityOnly | FilterStrategy::ZoneMapOnly) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| {
                self.pass_zone_map(block_idx, &ordered, conditions, ctx)
            });

            stats.zone_map_time_us = start.elapsed().as_micros() as u64;
            stats.after_zone_map = candidates.len();
        } else {
            stats.after_zone_map = candidates.len();
        }

        // ── L3: Bloom Filter（等值预判）──
        if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::EqualityOnly) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| {
                self.pass_bloom(block_idx, &ordered, conditions, ctx)
            });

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
        let meta = &ctx.block_metas[block_idx];

        for cond in &conditions.conditions {
            let field = cond.field();
            if let Some(zm) = meta.zone_maps.get(field) {
                if !self.check_zone_map(cond, zm) {
                    return false;
                }
            }
        }
        true
    }

    /// 检查单个 ZoneMap 是否满足条件
    fn check_zone_map(&self, cond: &FilterCondition, zm: &ZoneMap) -> bool {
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
        let meta = &ctx.block_metas[block_idx];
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

// ========================================================================
// 块级别标量过滤 (Block Scalar Filter)
// ========================================================================

/// 在块内部逐行过滤（L4 精确过滤）
///
/// 检查 ColumnValue 是否满足 FilterCondition
pub fn evaluate_condition(value: &ColumnValue, cond: &FilterCondition) -> bool {
    match cond {
        FilterCondition::Eq { value: target, .. } => value == target,
        FilterCondition::Gt { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v > t,
                _ => false,
            }
        }
        FilterCondition::Gte { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v >= t,
                _ => false,
            }
        }
        FilterCondition::Lt { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v < t,
                _ => false,
            }
        }
        FilterCondition::Lte { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v <= t,
                _ => false,
            }
        }
        FilterCondition::Between { low, high, .. } => {
            match (value.as_f64(), low.as_f64(), high.as_f64()) {
                (Some(v), Some(lo), Some(hi)) => v >= lo && v <= hi,
                _ => false,
            }
        }
        FilterCondition::Contains { pattern, .. } => {
            match value.as_str() {
                Some(s) => s.contains(pattern.as_str()),
                None => false,
            }
        }
    }
}

/// 批量过滤行 — 返回满足所有条件的行索引
pub fn filter_rows(
    rows: &[HashMap<String, ColumnValue>],
    conditions: &FilterGroup,
) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            conditions.conditions.iter().all(|cond| {
                row.get(cond.field())
                    .map(|v| evaluate_condition(v, cond))
                    .unwrap_or(false)
            })
        })
        .map(|(i, _)| i)
        .collect()
}

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_ctx() -> TableFilterContext {
        let mut ctx = TableFilterContext::new(10);

        // Aeris Filter: age 列 [0, 100], [100, 200], ..., [900, 1000]
        let mins: Vec<i64> = (0..10).map(|i| i as i64 * 100).collect();
        let maxs: Vec<i64> = (0..10).map(|i| i as i64 * 100 + 99).collect();
        ctx.set_aeris("age", AerisFilter::build(mins, maxs));

        // ZoneMap + Bloom per block
        for i in 0..10 {
            ctx.set_block_zone_map(i, "age", ZoneMap {
                min: ColumnValue::Int64(i as i64 * 100),
                max: ColumnValue::Int64(i as i64 * 100 + 99),
                null_count: 0,
                distinct_count: 100,
            });

            let mut bloom = FieldBloomFilters::new();
            bloom.insert("status", "active", 100);
            bloom.insert("status", "inactive", 100);
            bloom.insert("name", &format!("user_{}", i), 100);
            ctx.set_block_bloom(i, bloom);
        }

        ctx
    }

    #[test]
    fn test_filter_condition_types() {
        let eq = FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("alice".into()) };
        assert!(eq.is_equality());
        assert!(!eq.is_range());
        assert_eq!(eq.field(), "name");

        let gt = FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(25) };
        assert!(gt.is_range());
        assert!(!gt.is_equality());
        assert_eq!(gt.numeric_range(), Some((26, i64::MAX)));
    }

    #[test]
    fn test_filter_group() {
        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(25) })
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

        assert_eq!(group.conditions.len(), 2);

        let groups = group.group_by_field();
        assert_eq!(groups.len(), 2);
        assert!(groups.contains_key("age"));
        assert!(groups.contains_key("status"));
    }

    #[test]
    fn test_strategy_selection() {
        let ctx = make_test_ctx();

        // 范围查询 → RangeOnly 或 FullCascade
        let range_group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(250) });
        let strategy = select_strategy(&range_group, &ctx);
        assert!(matches!(strategy, FilterStrategy::RangeOnly | FilterStrategy::FullCascade));

        // 等值查询 → EqualityOnly 或 FullCascade
        let eq_group = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });
        let strategy = select_strategy(&eq_group, &ctx);
        assert!(matches!(strategy, FilterStrategy::EqualityOnly | FilterStrategy::FullCascade));

        // 空条件 → FullScan
        let empty = FilterGroup::new();
        assert_eq!(select_strategy(&empty, &ctx), FilterStrategy::FullScan);
    }

    #[test]
    fn test_selectivity_estimation() {
        let eq = FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("alice".into()) };
        let sel = estimate_selectivity(&eq, None);
        assert!(sel > 0.0 && sel <= 1.0);

        let zm = ZoneMap {
            min: ColumnValue::Int64(0),
            max: ColumnValue::Int64(1000),
            null_count: 0,
            distinct_count: 500,
        };
        let sel_with_zm = estimate_selectivity(&eq, Some(&zm));
        assert!(sel_with_zm > 0.0 && sel_with_zm < 0.1);

        let between = FilterCondition::Between {
            field: "age".into(),
            low: ColumnValue::Int64(200),
            high: ColumnValue::Int64(400),
        };
        let sel_range = estimate_selectivity(&between, Some(&zm));
        assert!(sel_range > 0.0 && sel_range < 1.0);
    }

    #[test]
    fn test_order_by_selectivity() {
        let ctx = make_test_ctx();
        let group = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) })
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(50) });

        let order = order_by_selectivity(&group.conditions, &ctx);
        assert_eq!(order.len(), 2);
    }

    #[test]
    fn test_filter_optimizer_range_query() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 查询 age > 250 → 应该只返回 block 3+
        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(250) });

        let (candidates, stats) = optimizer.filter(&group, &ctx);

        // 剪枝后块数应 < 总块数
        assert!(candidates.len() < 10, "should prune some blocks, got {} candidates", candidates.len());
        assert!(stats.total_blocks == 10);
        assert!(stats.pruning_rate() > 0.0, "should have some pruning");

        // block 0 (age 0-99) 和 block 1 (100-199) 和 block 2 (200-299) 应该被排除
        assert!(!candidates.contains(&0));
        assert!(!candidates.contains(&1));
    }

    #[test]
    fn test_filter_optimizer_equality_query() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 查询 status = "active" → Bloom 无法排除（active 在所有块中）
        let group = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

        let (candidates, stats) = optimizer.filter(&group, &ctx);
        // Bloom 包含 "active" → 不排除
        assert!(candidates.len() > 0);

        // 查询 status = "nonexistent" → Bloom 应排除所有块
        let group2 = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("nonexistent".into()) });

        let (candidates2, _) = optimizer.filter(&group2, &ctx);
        assert!(candidates2.is_empty(), "Bloom should exclude all blocks for nonexistent value");
    }

    #[test]
    fn test_filter_optimizer_combined_query() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 混合查询: age > 200 AND status = "active"
        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(200) })
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

        let (candidates, stats) = optimizer.filter(&group, &ctx);

        // 应该被范围条件剪枝
        assert!(candidates.len() < 10);
        assert!(stats.after_aeris <= 10);
    }

    #[test]
    fn test_filter_optimizer_empty_conditions() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        let group = FilterGroup::new();
        let (candidates, _) = optimizer.filter(&group, &ctx);
        assert_eq!(candidates.len(), 10); // 无条件 → 全部块
    }

    #[test]
    fn test_filter_optimizer_stats() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(500) });

        let (_, stats) = optimizer.filter(&group, &ctx);

        assert_eq!(stats.total_blocks, 10);
        assert!(stats.final_candidates < 10);
        assert!(stats.pruning_rate() > 0.0);
        assert_eq!(stats.queries_processed, 1);
    }

    #[test]
    fn test_evaluate_condition() {
        let val = ColumnValue::Int64(42);

        assert!(evaluate_condition(&val, &FilterCondition::Eq { field: "x".into(), value: ColumnValue::Int64(42) }));
        assert!(!evaluate_condition(&val, &FilterCondition::Eq { field: "x".into(), value: ColumnValue::Int64(43) }));
        assert!(evaluate_condition(&val, &FilterCondition::Gt { field: "x".into(), value: ColumnValue::Int64(40) }));
        assert!(!evaluate_condition(&val, &FilterCondition::Gt { field: "x".into(), value: ColumnValue::Int64(42) }));
        assert!(evaluate_condition(&val, &FilterCondition::Lt { field: "x".into(), value: ColumnValue::Int64(50) }));
        assert!(evaluate_condition(&val, &FilterCondition::Between { field: "x".into(), low: ColumnValue::Int64(40), high: ColumnValue::Int64(50) }));

        let str_val = ColumnValue::String("hello world".into());
        assert!(evaluate_condition(&str_val, &FilterCondition::Contains { field: "x".into(), pattern: "world".into() }));
        assert!(!evaluate_condition(&str_val, &FilterCondition::Contains { field: "x".into(), pattern: "xyz".into() }));
    }

    #[test]
    fn test_filter_rows() {
        let rows = vec![
            HashMap::from([
                ("name".into(), ColumnValue::String("Alice".into())),
                ("age".into(), ColumnValue::Int64(25)),
            ]),
            HashMap::from([
                ("name".into(), ColumnValue::String("Bob".into())),
                ("age".into(), ColumnValue::Int64(30)),
            ]),
            HashMap::from([
                ("name".into(), ColumnValue::String("Charlie".into())),
                ("age".into(), ColumnValue::Int64(35)),
            ]),
        ];

        let conditions = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(28) });

        let result = filter_rows(&rows, &conditions);
        assert_eq!(result, vec![1, 2]);

        let conditions2 = FilterGroup::new()
            .and(FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("Alice".into()) });

        let result2 = filter_rows(&rows, &conditions2);
        assert_eq!(result2, vec![0]);
    }

    #[test]
    fn test_filter_stats_pruning_rate() {
        let stats = FilterStats {
            total_blocks: 100,
            after_aeris: 60,
            after_zone_map: 30,
            after_bloom: 15,
            final_candidates: 15,
            ..Default::default()
        };
        assert!((stats.pruning_rate() - 0.85).abs() < 0.01);
        assert!((stats.aeris_contribution() - 0.4).abs() < 0.01);
    }

    #[test]
    fn test_between_numeric_range() {
        let cond = FilterCondition::Between {
            field: "age".into(),
            low: ColumnValue::Int64(20),
            high: ColumnValue::Int64(40),
        };
        assert_eq!(cond.numeric_range(), Some((20, 40)));
    }

    #[test]
    fn test_optimizer_reset_stats() {
        let mut optimizer = FilterOptimizer::new();
        let ctx = make_test_ctx();

        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(500) });
        optimizer.filter(&group, &ctx);
        assert!(optimizer.stats().queries_processed > 0);

        optimizer.reset_stats();
        assert_eq!(optimizer.stats().queries_processed, 0);
    }

    #[test]
    fn test_optimizer_multiple_queries() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 查询 1: age > 800 → 应只剩最后几个块
        let g1 = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(800) });
        let (c1, _) = optimizer.filter(&g1, &ctx);
        assert!(c1.len() <= 3, "age>800 should have very few candidates");

        // 查询 2: age > 0 → 几乎不剪枝
        let g2 = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(0) });
        let (c2, _) = optimizer.filter(&g2, &ctx);
        assert!(c2.len() >= 9, "age>0 should have most blocks");

        assert_eq!(optimizer.stats().queries_processed, 2);
    }
}
