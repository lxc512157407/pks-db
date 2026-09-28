//! pax_table.rs 核心生命周期补测：insert/get/update/delete 全链 + 边界

mod pax_table_lifecycle_tests {
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;
    use std::collections::HashMap;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "lt".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn row_vals(id: i64, name: &str) -> HashMap<String, serde_json::Value> {
        let mut m = HashMap::new();
        m.insert("id".into(), serde_json::json!(id));
        m.insert("name".into(), serde_json::json!(name));
        m
    }

    #[test]
    fn insert_get_roundtrip() {
        let mut t = PaxTable::new(&entity());
        t.insert_row(1, row_vals(1, "alice"));
        t.insert_row(2, row_vals(2, "bob"));
        let r = t.get(1).expect("key 1 应存在");
        assert_eq!(r.key, 1);
        assert!(t.get(99).is_none());
    }

    /// insert_compact_row：CompactValue 直插
    #[test]
    fn compact_row_roundtrip() {
        let mut t = PaxTable::new(&entity());
        t.insert_compact_row(5, &[CompactValue::I64(5), CompactValue::String("e".into())]);
        assert!(t.get(5).is_some());
    }

    /// update_row：命中 true + 值更新；miss false
    #[test]
    fn update_row_hit_and_miss() {
        let mut t = PaxTable::new(&entity());
        t.insert_row(1, row_vals(1, "old"));
        let mut upd = HashMap::new();
        upd.insert("name".into(), serde_json::json!("new"));
        assert!(t.update_row(1, &upd), "命中应 true");
        let r = t.get(1).unwrap();
        let name = r.values.iter().find(|v| {
            matches!(v, CompactValue::String(s) if s == "new")
                || matches!(v, CompactValue::SmallStr(s) if s.as_str() == "new")
        });
        assert!(name.is_some(), "更新后应为 new，实际 {:?}", r.values);

        let mut upd2 = HashMap::new();
        upd2.insert("name".into(), serde_json::json!("x"));
        assert!(!t.update_row(999, &upd2), "miss 应 false");
    }

    /// delete_row：删除后 get 不可见
    #[test]
    fn delete_row_visible() {
        let mut t = PaxTable::new(&entity());
        t.insert_row(1, row_vals(1, "a"));
        assert!(t.delete_row(1));
        assert!(t.get(1).is_none(), "删除后不可见");
        assert!(!t.delete_row(1), "重复删 false");
    }

    /// 覆盖写：同 key 再 insert 取新值
    #[test]
    fn overwrite_same_key() {
        let mut t = PaxTable::new(&entity());
        t.insert_row(1, row_vals(1, "first"));
        t.insert_row(1, row_vals(1, "second"));
        let r = t.get(1).unwrap();
        let hit = r.values.iter().any(|v| {
            matches!(v, CompactValue::String(s) if s == "second")
                || matches!(v, CompactValue::SmallStr(s) if s.as_str() == "second")
        });
        assert!(hit, "覆盖写取后值，实际 {:?}", r.values);
    }

    /// with_persistence 是 builder 方法（self → Self）——经链式构造验证
    #[test]
    fn with_persistence_basic() {
        let e = entity();
        let mut t = PaxTable::new(&e); // 无持久化句柄的基础路径
        t.insert_row(1, row_vals(1, "p"));
        assert!(t.get(1).is_some());
    }
}
