/// Zone Map 相关类型定义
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
