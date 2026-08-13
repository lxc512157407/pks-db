//! ZoneMap/Bloom 裁剪接口
//!
//! 为 filter_optimizer 提供 Region 级候选裁剪能力。

use crate::storage::bitcask::region::types::RegionMeta;

/// Region 级裁剪 trait
///
/// filter_optimizer 通过此 trait 获取 ZoneMap/Bloom 统计数据，
/// 决定哪些 Region 需要扫描，哪些可以跳过。
pub trait ZoneMapPruner {
    /// 返回所有已封印 Region 的元数据（用于 ZoneMap/Bloom 裁剪）
    fn sealed_regions(&self) -> Vec<RegionMeta>;

    /// 判断指定字段的范围条件是否可能命中本 Region
    fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool;
}

impl ZoneMapPruner for RegionMeta {
    fn sealed_regions(&self) -> Vec<RegionMeta> {
        vec![self.clone()]
    }

    fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool {
        self.field_zone.may_match_field(field, low, high)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::bitcask::region::types::{FieldRange, RegionState};

    #[test]
    fn test_zone_map_pruner_empty() {
        let meta = RegionMeta::new(0, RegionState::Sealed, 0);
        let regions = meta.sealed_regions();
        assert_eq!(regions.len(), 1);
        assert!(regions[0].may_match_field("age", 10.0, 20.0));
    }

    #[test]
    fn test_zone_map_pruner_mismatch() {
        let mut meta = RegionMeta::new(0, RegionState::Sealed, 0);
        meta.field_zone.fields.insert(
            "age".to_string(),
            FieldRange {
                min: Some(30.0),
                max: Some(50.0),
            },
        );
        assert!(!meta.may_match_field("age", 10.0, 20.0));
        assert!(meta.may_match_field("age", 40.0, 60.0));
    }
}
