//! bitcask::region::types 子模块补测（sorted_index 0%、zone_map 0%、meta.rs 0%）
//! 与 engine/region（块元数据）区分：本目录是 engine 内 region 运行时类型。

mod sorted_index_tests {
    use crate::bitcask::region::types::SortedFieldIndex;

    #[test]
    fn from_entries_and_find_range() {
        let entries: Vec<(f64, u64)> = vec![
            (1.0, 10),
            (2.0, 20),
            (3.0, 30),
            (4.0, 40),
            (5.0, 50),
        ];
        let mut idx = SortedFieldIndex::from_entries(entries);
        idx.train_learned_index(); // 无 learned-index feature 时为 noop

        // [2.0, 5.0) → 2,3,4
        let hits = idx.find_range(2.0, 5.0);
        assert_eq!(hits, vec![20, 30, 40]);
        // 空区间
        assert!(idx.find_range(10.0, 20.0).is_empty());
    }

    #[test]
    fn find_exact_dedup() {
        let entries: Vec<(f64, u64)> = vec![(1.5, 1), (2.5, 2), (2.5, 3), (3.5, 4)];
        let mut idx = SortedFieldIndex::from_entries(entries);
        let mut hits = idx.find_exact(2.5);
        hits.sort();
        assert_eq!(hits, vec![2, 3]);
        assert!(idx.find_exact(9.9).is_empty());
    }

    #[test]
    fn empty_index_queries() {
        let mut idx = SortedFieldIndex::from_entries(vec![]);
        idx.train_learned_index();
        assert!(idx.find_range(0.0, 100.0).is_empty());
        assert!(idx.find_exact(1.0).is_empty());
    }
}

mod zone_map_tests {
    use crate::bitcask::region::types::{FieldRange, FieldZoneMap, KeyZoneMap};

    #[test]
    fn field_range_update_and_match() {
        let mut r = FieldRange::default();
        assert!(r.may_match(0.0, 100.0), "空 range 恒可能命中");
        r.update(5.0);
        r.update(10.0);
        r.update(7.0);
        assert_eq!(r.min, Some(5.0));
        assert_eq!(r.max, Some(10.0));
        // [low,high] 与 [5,10] 相交判定
        assert!(r.may_match(9.0, 20.0));
        assert!(r.may_match(0.0, 5.0));
        assert!(!r.may_match(11.0, 20.0));
        assert!(!r.may_match(0.0, 4.9));
    }

    #[test]
    fn field_zone_map_per_field() {
        let mut zm = FieldZoneMap::default();
        zm.update_from_value("age", &serde_json::json!(30));
        zm.update_from_value("age", &serde_json::json!(60));
        zm.update_from_value("score", &serde_json::json!(0.5));
        // 非数值不进 map
        zm.update_from_value("name", &serde_json::json!("bob"));

        assert!(zm.may_match_field("age", 50.0, 70.0));
        assert!(!zm.may_match_field("age", 100.0, 200.0));
        // 未知字段保守返回 true
        assert!(zm.may_match_field("unknown", 0.0, 1.0));
        // name 字段不在 map（非数值）→ 保守 true
        assert!(zm.may_match_field("name", 0.0, 1.0));
    }

    #[test]
    fn key_zone_map_min_max() {
        let mut km = KeyZoneMap::default();
        km.update(b"m");
        km.update(b"a");
        km.update(b"z");
        assert_eq!(km.min_key.as_deref(), Some(b"a".as_slice()));
        assert_eq!(km.max_key.as_deref(), Some(b"z".as_slice()));
    }
}

mod engine_meta_tests {
    use crate::bitcask::region::types::{RegionMeta, RegionState, OFFSET_MASK, DEFAULT_MAX_REGION_BYTES};
    use std::collections::HashMap;

    #[test]
    fn region_meta_new_and_field_update() {
        let mut meta = RegionMeta::new(7, RegionState::Open, 1024);
        assert_eq!(meta.id, 7);
        assert_eq!(meta.file_size, 1024);
        assert_eq!(meta.record_count, 0);

        // update_field 同步写 field_zone 与 field_zones_by_ns（🟠-22 隔离语义）
        meta.update_field(1, "age", &serde_json::json!(30));
        meta.update_field(1, "age", &serde_json::json!(60));
        meta.update_field(2, "age", &serde_json::json!(5));

        assert!(meta.field_zone.may_match_field("age", 50.0, 55.0));
        assert!(!meta.field_zone.may_match_field("age", 100.0, 200.0));
        // ns=2 的 zone 独立（min=5），不被 ns=1 的 [30,60] 污染
        let ns2 = meta.field_zones_by_ns.get(&2).unwrap();
        assert!(!ns2.may_match_field("age", 50.0, 55.0));
        let ns1 = meta.field_zones_by_ns.get(&1).unwrap();
        assert!(ns1.may_match_field("age", 50.0, 55.0));
    }

    #[test]
    fn offset_mask_and_default_constants() {
        assert_eq!(OFFSET_MASK, (1u64 << 48) - 1);
        assert_eq!(DEFAULT_MAX_REGION_BYTES, 64 * 1024 * 1024);
    }
}
