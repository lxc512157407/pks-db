//! Region 桥接适配器 (Region Bridge Adapter)
//!
//! 将生产 `RegionManager` 输出的 `Vec<RegionMeta>` 转换为
//! filter_optimizer 所需的 `TableFilterContext`。
//!
//! 数据流:
//!   RegionManager::sealed_regions() -> Vec<RegionMeta>
//!     ↓ (本模块)
//!   TableFilterContext { block_metas: Vec<BlockFilterMeta> }
//!     ↓
//!   FilterOptimizer::filter() -> Vec<usize> 候选 block 索引
//!     ↓ (回查)
//!   候选 block 索引 == RegionMeta 在 sealed_regions() 中的下标
//!
//! 说明:
//! - 生产 RegionMeta 只有 FieldZoneMap (min/max)，没有 Bloom/Aeris。
//!   Bloom/Aeris 路径在 TableFilterContext 里保持为 None，
//!   FilterOptimizer 会自动跳过不适用的级别（见 select_strategy）。
//! - 每个 sealed Region 对应一个 block。

use crate::storage::bitcask::region::RegionMeta;
use crate::storage::columnar_store::ColumnValue;
use crate::storage::zone_map::ZoneMap;

use super::context::TableFilterContext;

/// 把已封印 Region 列表转换为 filter_optimizer 的过滤上下文。
///
/// 每个 RegionMeta 映射为一个 block，其 FieldZoneMap 转换为
/// 列级 `ZoneMap { min, max, null_count: 0, distinct_count: 0 }`。
/// Bloom/Aeris 在生产 RegionMeta 中不存在，保持为空，
/// FilterOptimizer 会通过 select_strategy 自动跳过这些级别。
pub fn build_filter_context(sealed: &[RegionMeta]) -> TableFilterContext {
    let num_blocks = sealed.len();
    let mut ctx = TableFilterContext::new(num_blocks);
    for (block_idx, meta) in sealed.iter().enumerate() {
        for (field, range) in &meta.field_zone.fields {
            // FieldRange 只有 Option<f64>，转为 ColumnValue::F64
            let zm = ZoneMap {
                min: range.min.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
                max: range.max.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
                null_count: 0,
                distinct_count: 0,
            };
            ctx.set_block_zone_map(block_idx, field.clone(), zm);
        }
    }
    ctx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::bitcask::region::{FieldRange, RegionMeta, RegionState};

    #[test]
    fn build_context_empty() {
        let ctx = build_filter_context(&[]);
        assert_eq!(ctx.num_blocks, 0);
        assert!(ctx.block_metas.is_empty());
    }

    #[test]
    fn build_context_single_region() {
        let mut meta = RegionMeta::new(0, RegionState::Sealed, 1024);
        meta.field_zone.fields.insert(
            "age".to_string(),
            FieldRange {
                min: Some(10.0),
                max: Some(50.0),
            },
        );
        let ctx = build_filter_context(&[meta]);
        assert_eq!(ctx.num_blocks, 1);
        let zm = ctx.block_metas[0]
            .zone_maps
            .get("age")
            .expect("age zone map 应存在");
        assert_eq!(zm.min, ColumnValue::F64(10.0));
        assert_eq!(zm.max, ColumnValue::F64(50.0));
    }

    #[test]
    fn build_context_missing_range_kept_null() {
        // min/None 场景：转 ColumnValue::Null，FilterOptimizer 保守放行
        let mut meta = RegionMeta::new(1, RegionState::Sealed, 0);
        meta.field_zone.fields.insert(
            "score".to_string(),
            FieldRange {
                min: None,
                max: Some(99.0),
            },
        );
        let ctx = build_filter_context(&[meta]);
        let zm = ctx.block_metas[0]
            .zone_maps
            .get("score")
            .expect("score zone map 应存在");
        assert_eq!(zm.min, ColumnValue::Null);
        assert_eq!(zm.max, ColumnValue::F64(99.0));
    }

    /// 端到端：RegionManager 输出 → build_filter_context → FilterOptimizer 裁剪
    ///
    /// 构造两个已封印 Region：
    ///   - region 0: age ∈ [10, 30]
    ///   - region 1: age ∈ [40, 60]
    /// 查询 age > 35 应只保留 region 1（block 索引 1）。
    #[test]
    fn end_to_end_filter_optimizer_prunes_regions() {
        use crate::storage::columnar_store::ColumnValue;
        use crate::storage::filter_optimizer::{
            FilterCondition, FilterGroup, FilterOptimizer,
        };

        let mut meta0 = RegionMeta::new(0, RegionState::Sealed, 1024);
        meta0.field_zone.fields.insert(
            "age".to_string(),
            FieldRange {
                min: Some(10.0),
                max: Some(30.0),
            },
        );
        let mut meta1 = RegionMeta::new(1, RegionState::Sealed, 1024);
        meta1.field_zone.fields.insert(
            "age".to_string(),
            FieldRange {
                min: Some(40.0),
                max: Some(60.0),
            },
        );
        let sealed = vec![meta0, meta1];

        let ctx = build_filter_context(&sealed);
        let mut optimizer = FilterOptimizer::new();

        let mut group = FilterGroup::default();
        group.conditions.push(FilterCondition::Gt {
            field: "age".to_string(),
            value: ColumnValue::F64(35.0),
        });

        let (candidates, stats) = optimizer.filter(&group, &ctx);
        assert_eq!(stats.total_blocks, 2, "应有两个 block");
        assert!(
            candidates.contains(&1),
            "region 1 (age>=40) 应在候选中"
        );
        assert!(
            !candidates.contains(&0),
            "region 0 (age<=30) 应被 ZoneMap 裁剪掉"
        );
    }
}
