/// Zone Map 和排序索引测试：KeyZoneMap、FieldRange、FieldZoneMap、SortedFieldIndex
use pks_db::storage::bitcask::region::{
    FieldRange, FieldZoneMap, KeyZoneMap, RegionMeta, RegionState, SortedFieldIndex,
};

// ── KeyZoneMap 测试 ──

// test_key_zone_map_update_* 使用私有 update 方法，已注释
// #[test]
// fn test_key_zone_map_update_single_key() {
//     let mut zone = KeyZoneMap::default();
//     zone.update(b"hello");
//     assert_eq!(zone.min_key.as_deref(), Some(&b"hello"[..]));
//     assert_eq!(zone.max_key.as_deref(), Some(&b"hello"[..]));
// }
//
// #[test]
// fn test_key_zone_map_update_multiple_keys() {
//     let mut zone = KeyZoneMap::default();
//     zone.update(b"mango");
//     zone.update(b"apple");
//     zone.update(b"zebra");
//     zone.update(b"banana");
//     assert_eq!(zone.min_key.as_deref(), Some(&b"apple"[..]));
//     assert_eq!(zone.max_key.as_deref(), Some(&b"zebra"[..]));
// }

#[test]
fn test_key_zone_map_empty_default() {
    let zone = KeyZoneMap::default();
    assert!(zone.min_key.is_none());
    assert!(zone.max_key.is_none());
}

// ── FieldRange::may_match 测试 ──

#[test]
fn test_field_range_may_match_exact_overlap() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(fr.may_match(10.0, 20.0));
}

#[test]
fn test_field_range_may_match_query_inside_range() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(fr.may_match(12.0, 18.0));
}

#[test]
fn test_field_range_may_match_query_overlaps_left() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(fr.may_match(5.0, 15.0));
}

#[test]
fn test_field_range_may_match_query_overlaps_right() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(fr.may_match(15.0, 25.0));
}

#[test]
fn test_field_range_may_match_query_encloses_range() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(fr.may_match(0.0, 30.0));
}

#[test]
fn test_field_range_no_match_below() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(!fr.may_match(0.0, 9.0));
}

#[test]
fn test_field_range_no_match_above() {
    let fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    assert!(!fr.may_match(21.0, 30.0));
}

#[test]
fn test_field_range_may_match_no_stats() {
    let fr = FieldRange {
        min: None,
        max: None,
    };
    assert!(fr.may_match(0.0, 100.0));
}

#[test]
fn test_field_range_may_match_point_query_at_boundary() {
    let fr = FieldRange {
        min: Some(5.0),
        max: Some(5.0),
    };
    assert!(fr.may_match(5.0, 5.0));
    assert!(!fr.may_match(4.0, 4.0));
    assert!(!fr.may_match(6.0, 6.0));
}

#[test]
fn test_field_range_update_from_none() {
    let mut fr = FieldRange::default();
    fr.update(42.0);
    assert_eq!(fr.min, Some(42.0));
    assert_eq!(fr.max, Some(42.0));
}

#[test]
fn test_field_range_update_extends_range() {
    let mut fr = FieldRange {
        min: Some(10.0),
        max: Some(20.0),
    };
    fr.update(5.0);
    assert_eq!(fr.min, Some(5.0));
    assert_eq!(fr.max, Some(20.0));
    fr.update(25.0);
    assert_eq!(fr.min, Some(5.0));
    assert_eq!(fr.max, Some(25.0));
}

#[test]
fn test_field_range_update_negative_values() {
    let mut fr = FieldRange::default();
    fr.update(-100.0);
    fr.update(50.0);
    fr.update(-200.0);
    assert_eq!(fr.min, Some(-200.0));
    assert_eq!(fr.max, Some(50.0));
}

// ── FieldZoneMap 测试 ──

#[test]
fn test_field_zone_map_may_match_field_existing() {
    let mut fzm = FieldZoneMap::default();
    fzm.update_from_value("age", &serde_json::json!(25));
    fzm.update_from_value("age", &serde_json::json!(35));
    fzm.update_from_value("age", &serde_json::json!(18));
    assert!(fzm.may_match_field("age", 18.0, 35.0));
    assert!(fzm.may_match_field("age", 20.0, 30.0));
    assert!(!fzm.may_match_field("age", 36.0, 50.0));
    assert!(!fzm.may_match_field("age", 0.0, 17.0));
}

#[test]
fn test_field_zone_map_may_match_field_missing() {
    let fzm = FieldZoneMap::default();
    assert!(fzm.may_match_field("nonexistent", 0.0, 100.0));
}

#[test]
fn test_field_zone_map_may_match_field_non_numeric() {
    let mut fzm = FieldZoneMap::default();
    fzm.update_from_value("name", &serde_json::json!("alice"));
    assert!(fzm.may_match_field("name", 0.0, 100.0));
}

#[test]
fn test_field_zone_map_update_multiple_fields() {
    let mut fzm = FieldZoneMap::default();
    fzm.update_from_value("age", &serde_json::json!(25));
    fzm.update_from_value("score", &serde_json::json!(95.5));
    fzm.update_from_value("age", &serde_json::json!(30));
    fzm.update_from_value("score", &serde_json::json!(80.0));
    assert!(fzm.may_match_field("age", 25.0, 30.0));
    assert!(!fzm.may_match_field("age", 0.0, 20.0));
    assert!(fzm.may_match_field("score", 80.0, 95.5));
    assert!(!fzm.may_match_field("score", 96.0, 100.0));
}

#[test]
fn test_field_zone_map_empty_has_no_fields() {
    let fzm = FieldZoneMap::default();
    assert!(fzm.fields.is_empty());
}

// ── SortedFieldIndex::find_range 测试 ──

#[test]
fn test_sorted_field_index_find_range_basic() {
    let idx = SortedFieldIndex::from_entries(vec![
        (1.0, 100),
        (3.0, 200),
        (5.0, 300),
        (7.0, 400),
        (9.0, 500),
    ]);
    let result = idx.find_range(3.0, 8.0);
    assert_eq!(result, vec![200, 300, 400]);
}

#[test]
fn test_sorted_field_index_find_range_no_match() {
    let idx = SortedFieldIndex::from_entries(vec![(1.0, 100), (2.0, 200), (3.0, 300)]);
    let result = idx.find_range(10.0, 20.0);
    assert!(result.is_empty());
}

#[test]
fn test_sorted_field_index_find_range_empty_index() {
    let idx = SortedFieldIndex::from_entries(vec![]);
    let result = idx.find_range(0.0, 100.0);
    assert!(result.is_empty());
}

#[test]
fn test_sorted_field_index_find_range_all_match() {
    let idx = SortedFieldIndex::from_entries(vec![(1.0, 10), (2.0, 20), (3.0, 30)]);
    let result = idx.find_range(0.0, 10.0);
    assert_eq!(result, vec![10, 20, 30]);
}

#[test]
fn test_sorted_field_index_find_range_left_exclusive() {
    let idx = SortedFieldIndex::from_entries(vec![(1.0, 10), (2.0, 20), (3.0, 30)]);
    let result = idx.find_range(2.0, 4.0);
    assert_eq!(result, vec![20, 30]);
}

#[test]
fn test_sorted_field_index_find_range_high_exclusive() {
    let idx = SortedFieldIndex::from_entries(vec![(1.0, 10), (2.0, 20), (3.0, 30)]);
    let result = idx.find_range(0.0, 2.0);
    assert_eq!(result, vec![10]);
}

#[test]
fn test_sorted_field_index_find_range_single_element() {
    let idx = SortedFieldIndex::from_entries(vec![(5.0, 42)]);
    let result = idx.find_range(5.0, 6.0);
    assert_eq!(result, vec![42]);
}

// 注释掉：RegionMeta::new 是私有API
/*
#[test]
fn test_region_meta_new_default() {
    let meta = RegionMeta::new(5, RegionState::Open, 1024);
    assert_eq!(meta.id, 5);
    assert_eq!(meta.state, RegionState::Open);
    assert_eq!(meta.record_count, 0);
    assert_eq!(meta.file_size, 1024);
    assert!(meta.key_zone.min_key.is_none());
    assert!(meta.key_zone.max_key.is_none());
    assert!(meta.field_zone.fields.is_empty());
    assert!(meta.sorted_indexes.is_empty());
}

#[test]
fn test_region_meta_new_sealed() {
    let meta = RegionMeta::new(0, RegionState::Sealed, 0);
    assert_eq!(meta.state, RegionState::Sealed);
    assert_eq!(meta.file_size, 0);
}
*/
