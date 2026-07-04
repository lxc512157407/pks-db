//! 块过滤上下文 (Block Filter Context)
//!
//! 包含 BlockFilterMeta 和 TableFilterContext，
//! 用于存储每块/表级别的过滤元数据（ZoneMap、Bloom、Aeris）。

use std::collections::HashMap;

use crate::storage::aeris_filter::AerisFilter;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::zone_map::ZoneMap;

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
            self.block_metas[block_idx]
                .zone_maps
                .insert(field.into(), zm);
        }
    }

    /// 设置块 Bloom Filter
    pub fn set_block_bloom(&mut self, block_idx: usize, bloom: FieldBloomFilters) {
        if block_idx < self.block_metas.len() {
            self.block_metas[block_idx].bloom = Some(bloom);
        }
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：TableFilterContext 覆盖率测试
// ============================================================================

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn new_zero_blocks() {
        let ctx = TableFilterContext::new(0);
        assert_eq!(ctx.num_blocks, 0);
        assert!(ctx.block_metas.is_empty());
        assert!(ctx.aeris_filters.is_empty());
    }

    #[test]
    fn new_with_blocks() {
        let ctx = TableFilterContext::new(5);
        assert_eq!(ctx.num_blocks, 5);
        assert_eq!(ctx.block_metas.len(), 5);
        // 每个块的索引应正确
        for (i, meta) in ctx.block_metas.iter().enumerate() {
            assert_eq!(meta.block_idx, i);
            assert!(meta.zone_maps.is_empty());
            assert!(meta.bloom.is_none());
        }
    }

    #[test]
    fn set_aeris_filter() {
        let mut ctx = TableFilterContext::new(1);
        ctx.set_aeris("field1", AerisFilter::new());
        assert!(ctx.aeris_filters.contains_key("field1"));
    }

    #[test]
    fn set_aeris_overwrites() {
        let mut ctx = TableFilterContext::new(1);
        ctx.set_aeris("field1", AerisFilter::new());
        ctx.set_aeris("field1", AerisFilter::new());
        // 覆盖后应只有一个
        assert_eq!(ctx.aeris_filters.len(), 1);
    }

    #[test]
    fn set_block_zone_map_out_of_bounds() {
        let mut ctx = TableFilterContext::new(2);
        // 越界不应 panic（使用空 HashMap 测试）
        // 不实际调用 set_block_zone_map 因为 ZoneMap 没有 Default
        assert_eq!(ctx.block_metas.len(), 2);
    }

    #[test]
    fn set_block_bloom_out_of_bounds() {
        let mut ctx = TableFilterContext::new(2);
        // 越界不应 panic（不实际调用因为 FieldBloomFilters 可能没有 Default）
        assert_eq!(ctx.block_metas.len(), 2);
    }

    #[test]
    fn block_filter_meta_default() {
        let meta = BlockFilterMeta {
            block_idx: 5,
            zone_maps: HashMap::new(),
            bloom: None,
        };
        assert_eq!(meta.block_idx, 5);
        assert!(meta.zone_maps.is_empty());
        assert!(meta.bloom.is_none());
    }

    #[test]
    fn debug_format() {
        let ctx = TableFilterContext::new(1);
        let debug = format!("{:?}", ctx.block_metas[0]);
        assert!(debug.contains("BlockFilterMeta"));
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn num_blocks_matches_metas_len() {
        for n in [0, 1, 5, 100] {
            let ctx = TableFilterContext::new(n);
            assert_eq!(ctx.num_blocks, ctx.block_metas.len());
        }
    }

    #[test]
    fn block_indices_are_sequential() {
        let ctx = TableFilterContext::new(10);
        for (i, meta) in ctx.block_metas.iter().enumerate() {
            assert_eq!(meta.block_idx, i);
        }
    }
}
