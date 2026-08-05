/// Region 元数据和常量定义
use std::collections::HashMap;

use super::sorted_index::SortedFieldIndex;
use super::zone_map::{FieldZoneMap, KeyZoneMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionState {
    Open,
    Sealed,
}

#[derive(Debug, Clone)]
pub struct RegionMeta {
    pub id: u16,
    pub state: RegionState,
    pub key_zone: KeyZoneMap,
    pub field_zone: FieldZoneMap,
    /// 按 namespace 分组的 ZoneMap（🟠-22 修复跨表污染）。
    ///
    /// `field_zone` 是跨表聚合的（所有 namespace 混在一起），保留用于向后兼容
    /// 和 zone_map_candidates 等历史接口。新接口应使用 `field_zones_by_ns`。
    pub field_zones_by_ns: HashMap<u16, FieldZoneMap>,
    pub record_count: u64,
    pub file_size: u64,
    pub sorted_indexes: HashMap<String, SortedFieldIndex>,
}

impl RegionMeta {
    pub(crate) fn new(id: u16, state: RegionState, file_size: u64) -> Self {
        Self {
            id,
            state,
            key_zone: KeyZoneMap::default(),
            field_zone: FieldZoneMap::default(),
            field_zones_by_ns: HashMap::new(),
            record_count: 0,
            file_size,
            sorted_indexes: HashMap::new(),
        }
    }

    /// 更新指定 namespace 的字段 ZoneMap（🟠-22）。
    ///
    /// 同时更新跨表聚合的 `field_zone`（向后兼容）和按表隔离的 `field_zones_by_ns`。
    pub(crate) fn update_field(&mut self, ns_id: u16, field: &str, value: &serde_json::Value) {
        self.field_zone.update_from_value(field, value);
        self.field_zones_by_ns
            .entry(ns_id)
            .or_default()
            .update_from_value(field, value);
    }
}

/// 常量
const _OFFSET_BITS: u64 = 48;
pub const OFFSET_MASK: u64 = (1u64 << 48) - 1;
pub const DEFAULT_MAX_REGION_BYTES: u64 = 64 * 1024 * 1024;
