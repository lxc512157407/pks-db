/// Region 类型定义：Zone Map、排序索引、元数据

use std::collections::HashMap;

/// 单个数值字段的 Zone Map
#[derive(Debug, Clone, Default)]
pub struct FieldRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl FieldRange {
    pub fn update(&mut self, value: f64) {
        if self.min.is_none_or(|min| value < min) {
            self.min = Some(value);
        }
        if self.max.is_none_or(|max| value > max) {
            self.max = Some(value);
        }
    }

    /// 判断查询范围 [low, high] 是否可能与本 region 有交集
    pub fn may_match(&self, low: f64, high: f64) -> bool {
        match (self.min, self.max) {
            (Some(rmin), Some(rmax)) => rmin <= high && rmax >= low,
            _ => true,
        }
    }
}

/// 所有字段的 Zone Map 集合
#[derive(Debug, Clone, Default)]
pub struct FieldZoneMap {
    pub fields: HashMap<String, FieldRange>,
}

impl FieldZoneMap {
    pub fn update_from_value(&mut self, field: &str, value: &serde_json::Value) {
        if let Some(n) = value.as_f64() {
            self.fields.entry(field.to_string()).or_default().update(n);
        }
    }

    /// 判断指定字段的范围条件是否可能命中本 region
    pub fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool {
        self.fields
            .get(field)
            .map_or(true, |range| range.may_match(low, high))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionState {
    Open,
    Sealed,
}

#[derive(Debug, Clone, Default)]
pub struct KeyZoneMap {
    pub min_key: Option<Vec<u8>>,
    pub max_key: Option<Vec<u8>>,
}

impl KeyZoneMap {
    pub(crate) fn update(&mut self, key: &[u8]) {
        if self.min_key.as_ref().is_none_or(|min| key < min.as_slice()) {
            self.min_key = Some(key.to_vec());
        }
        if self.max_key.as_ref().is_none_or(|max| key > max.as_slice()) {
            self.max_key = Some(key.to_vec());
        }
    }
}

/// 排序索引：按字段值排序的 (value, record_ptr) 数组
#[derive(Debug, Clone, Default)]
pub struct SortedFieldIndex {
    pub entries: Vec<(f64, u64)>,
}

impl SortedFieldIndex {
    /// 二分查找范围 [low, high) 内的所有 record_ptr
    pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
        let start = self.entries.partition_point(|(v, _)| *v < low);
        let end = self.entries.partition_point(|(v, _)| *v < high);
        self.entries[start..end].iter().map(|(_, ptr)| *ptr).collect()
    }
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
