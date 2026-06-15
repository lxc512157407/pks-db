//! 块过滤上下文 (Block Filter Context)
//!
//! 包含 BlockFilterMeta 和 TableFilterContext，
//! 用于存储每块/表级别的过滤元数据（ZoneMap、Bloom、Aeris）。

use std::collections::HashMap;

use crate::storage::aeris_filter::AerisFilter;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::ZoneMap;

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
