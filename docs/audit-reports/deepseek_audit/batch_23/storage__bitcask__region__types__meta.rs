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
            record_count: 0,
            file_size,
            sorted_indexes: HashMap::new(),
        }
    }
}

/// 常量
const _OFFSET_BITS: u64 = 48;
pub const OFFSET_MASK: u64 = (1u64 << 48) - 1;
pub const DEFAULT_MAX_REGION_BYTES: u64 = 64 * 1024 * 1024;
