//! pax_scan_filter.rs 补测（基线 32%）
//! 覆盖：scan_single_block（SIMD/scalar/逻辑算子三分支 + zone_map/bloom 拒绝）、
//! scan_buffer_filtered（buffer 未旋转型）。

use crate::pax_backend::PaxBlock;
use crate::pax_backend::PaxTable;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::{Value, json};
use std::collections::HashMap;

fn entity3(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 建表 + 写 rows + 旋转成块（key=i, score=i*10, name=format!("n{}", i%2)）
/// 手动构造已旋转的单块表（照搬 mod_helpers_tests 的 rotate_from_rows 样板）
fn table_with_block(row_count: usize) -> PaxTable {
    let mut t = PaxTable::new(&entity3("flt_t"));
    let rows: Vec<(i64, HashMap<String, Value>)> = (0..row_count)
        .map(|i| {
            (
                i as i64,
                [
                    ("id".to_string(), json!(i as i64)),
                    ("score".to_string(), json!((i * 10) as i64)),
                    ("name".to_string(), json!(format!("n{}", i % 2))),
                ]
                .into_iter()
                .collect(),
            )
        })
        .collect();
    let names: Vec<String> = entity3("flt_t")
        .fields
        .iter()
        .map(|f| f.name.clone())
        .collect();
    let block = PaxBlock::rotate_from_rows(&rows, &names);
    t.blocks.push(block);
    t.tiered.register_hot(0, 256);
    t
}

mod scan_filter_tests {
    use super::*;

    #[test]
    fn single_block_eq_filter() {
        let t = table_with_block(8);
        // 显式调用 scan_single_block：SIMD Eq 快路径（score 列 idx=1）
        use pks_common::protocol_types::FilterOp;
        let specs = vec![(1usize, FilterOp::Eq(json!(30)))];
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!(30));
        let names_arc = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        let rows = t.scan_single_block(0, &specs, &filters, &names_arc, 3, None);
        assert_eq!(rows.len(), 1, "score=30 应命中 1 行");
        assert_eq!(rows[0].key, 3);
    }

    /// Gt 范围过滤（SIMD Gt 分支）
    #[test]
    fn single_block_gt_filter() {
        let t = table_with_block(8);
        use pks_common::protocol_types::FilterOp;
        let specs = vec![(1usize, FilterOp::Gt(50.0))];
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!({"$gt": 50}));
        let names_arc = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        let rows = t.scan_single_block(0, &specs, &filters, &names_arc, 3, None);
        assert_eq!(rows.len(), 2, "score>50 应命中 60,70 共 2 行");
    }

    #[test]
    fn buffer_filter_before_rotation() {
        let mut t = PaxTable::new(&entity3("buf_f"));
        for i in 0..5 {
            let mut values = HashMap::new();
            values.insert("id".to_string(), json!(i as i64));
            values.insert("score".to_string(), json!(i as i64));
            values.insert("name".to_string(), json!("x"));
            t.insert_row(i as i64, values);
        }
        // 全部在 buffer（未旋转）
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!(3));
        let rows = t.scan_buffer_filtered(&filters);
        assert_eq!(rows.len(), 1);
    }

    /// $or 块路径验收（缺陷 #2 已修）：row_matches_filters 增加 FilterOp::Or/And/Nor/Not
    /// 前置分支，委托 pks-common eval_filter_op_logical 求值（与 filter_rows 同语义）。
    #[test]
    fn logical_or_via_block_path() {
        let t = table_with_block(6);
        let mut filters = HashMap::new();
        filters.insert("$or".to_string(), json!([{"score": 10}, {"score": 40}]));
        let names_arc = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        // 逻辑算子时 filter_specs 传空（内部 has_logical_ops 分支接管）
        let rows = t.scan_single_block(0, &[], &filters, &names_arc, 3, None);
        assert_eq!(rows.len(), 2, "$or 应命中 score=10 和 40");
    }

    /// $and 逻辑算子：所有条件组全部满足
    #[test]
    fn logical_and_via_block_path() {
        let t = table_with_block(6);
        let mut filters = HashMap::new();
        filters.insert(
            "$and".to_string(),
            json!([
                {"score": {"$gte": 20}},
                {"score": {"$lt": 50}}
            ]),
        );
        let names_arc = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        let rows = t.scan_single_block(0, &[], &filters, &names_arc, 3, None);
        assert_eq!(
            rows.len(),
            3,
            "$and 应命中 score 20/30/40（0/10 不满足 gte20，50 不满足 lt50）"
        );
    }

    /// $not 逻辑算子：子条件取反
    #[test]
    fn logical_not_via_block_path() {
        let t = table_with_block(6);
        let mut filters = HashMap::new();
        filters.insert("$not".to_string(), json!({"score": 30}));
        let names_arc = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        let rows = t.scan_single_block(0, &[], &filters, &names_arc, 3, None);
        assert_eq!(rows.len(), 5, "$not(score=30) 应排除 id=3，剩余 5 行");
    }

    /// $nor 逻辑算子：所有条件组都不满足
    #[test]
    fn logical_nor_via_block_path() {
        let t = table_with_block(6);
        let mut filters = HashMap::new();
        filters.insert(
            "$nor".to_string(),
            json!([
                {"score": 10},
                {"score": 30}
            ]),
        );
        let names_arc = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        let rows = t.scan_single_block(0, &[], &filters, &names_arc, 3, None);
        assert_eq!(rows.len(), 4, "$nor 应排除 score=10/30，剩余 id 0/2/4/5");
    }

    #[test]
    fn buffer_filter_no_match() {
        let mut t = PaxTable::new(&entity3("buf_none"));
        for i in 0..4 {
            let mut values = HashMap::new();
            values.insert("id".to_string(), json!(i as i64));
            values.insert("score".to_string(), json!(i as i64));
            values.insert("name".to_string(), json!("x"));
            t.insert_row(i as i64, values);
        }
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!(999));
        assert!(t.scan_buffer_filtered(&filters).is_empty());
    }

    /// 空过滤 = 全表（走 scan_impl 透传语义）
    #[test]
    fn buffer_filter_empty_is_all() {
        let mut t = PaxTable::new(&entity3("buf_all"));
        for i in 0..3 {
            let mut values = HashMap::new();
            values.insert("id".to_string(), json!(i as i64));
            values.insert("score".to_string(), json!(i as i64));
            values.insert("name".to_string(), json!("x"));
            t.insert_row(i as i64, values);
        }
        let filters = HashMap::new();
        assert_eq!(t.scan_buffer_filtered(&filters).len(), 3);
    }
}
