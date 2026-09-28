//! pax_table_scan.rs 补测：PaxTable 扫描族（scan_all/projected/filtered/range/keys）

mod pax_scan_more_tests {
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;
    use std::collections::HashMap;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "sc".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "grp".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "tag".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn filled(n: i64) -> PaxTable {
        let mut t = PaxTable::new(&entity());
        let mut rows: Vec<(i64, Vec<CompactValue>)> = Vec::new();
        for i in 0..n {
            rows.push((
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::I64(i % 3),
                    CompactValue::String(format!("t{}", i % 2)),
                ],
            ));
        }
        t.insert_compact_batch(rows);
        t
    }

    #[test]
    fn scan_all_count() {
        let t = filled(50);
        let rows = t.scan_all();
        assert_eq!(rows.len(), 50);
    }

    /// 投影：只取 id/tag 列（行值数量按投影裁剪由调用方 Row 语义决定——
    /// 此处验证调用安全与返回行数）
    #[test]
    fn scan_projected_call() {
        let t = filled(30);
        let fields = vec!["id".to_string(), "tag".to_string()];
        let rows = t.scan_projected(&fields);
        assert_eq!(rows.len(), 30);
    }

    /// 过滤：grp == 1 命中 1/3 行
    #[test]
    fn scan_filtered_eq() {
        let t = filled(30);
        let mut filters = HashMap::new();
        filters.insert("grp".to_string(), serde_json::json!(1));
        let rows = t.scan_filtered(&filters);
        assert_eq!(rows.len(), 10, "grp=1 在 0..30 中占 10 行");
    }

    /// 过滤 + 投影组合
    #[test]
    fn scan_filtered_projected_combo() {
        let t = filled(21);
        let mut filters = HashMap::new();
        filters.insert("grp".to_string(), serde_json::json!(2));
        let fields = vec!["id".to_string()];
        let rows = t.scan_filtered_projected(&filters, &fields);
        assert_eq!(rows.len(), 7);
    }

    /// scan_keys_pruned：排除集 + 空 hints
    #[test]
    fn scan_keys_pruned_safe() {
        use std::collections::HashSet;
        let t = filled(10);
        let mut exclude = HashSet::new();
        exclude.insert(3i64);
        let chunks = t.scan_keys_pruned(&exclude, &HashMap::new());
        // 返回 ColumnarChunk 列表——验证排除生效（总行数 9）
        let total: usize = chunks.iter().map(|c| c.num_rows()).sum();
        assert_eq!(total, 9, "排除 key=3 后应 9 行");
    }
}
