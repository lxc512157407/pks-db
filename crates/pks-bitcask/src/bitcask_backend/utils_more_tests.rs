//! bitcask_backend/utils.rs 补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 56.10%——get_field_names/get_field_types、
//! hashmap_to_row 的 F64 字符串矫正分支（DuckDB infinity_test 实锤路径）、
//! 空表 schema 分支、extract_field_from_json。

use crate::bitcask_backend::utils::{
    extract_field_from_json, get_field_names, get_field_types, hashmap_to_row,
};
use dashmap::DashMap;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::CompactValue;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn field(name: &str, t: FieldType) -> FieldDef {
    FieldDef {
        name: name.to_string(),
        field_type: t,
        ..FieldDef::default()
    }
}

fn registry_with_f64_col() -> DashMap<String, EntityDef> {
    let graph = DashMap::new();
    graph.insert(
        "floats".to_string(),
        EntityDef {
            table_name: "floats".to_string(),
            fields: vec![field("id", FieldType::I64), field("v", FieldType::F64)],
            ..EntityDef::default()
        },
    );
    graph
}

/// get_field_names / get_field_types：按注册顺序回；未知表回空
#[test]
fn field_name_type_order_contract() {
    let graph = registry_with_f64_col();
    let names = get_field_names("floats", &graph);
    assert_eq!(*names, vec!["id".to_string(), "v".to_string()]);
    let types = get_field_types("floats", &graph);
    assert_eq!(*types, vec![FieldType::I64, FieldType::F64]);

    let missing = get_field_names("no_such", &graph);
    assert!(missing.is_empty(), "未知表 → 空 schema");
    assert!(get_field_types("no_such", &graph).is_empty());
}

/// F64 列的字符串值直转 CompactValue::F64（"INF" 无法走 serde_json 数值中转）
#[test]
fn hashmap_to_row_coerces_f64_strings() {
    let graph = registry_with_f64_col();
    let names = get_field_names("floats", &graph);
    let types = get_field_types("floats", &graph);

    let mut m: HashMap<String, serde_json::Value> = HashMap::new();
    m.insert("id".to_string(), json!(1));
    m.insert("v".to_string(), json!("INF"));
    let row = hashmap_to_row(9, &m, &names, &types);
    assert_eq!(row.key, 9);
    assert_eq!(row.values[1], CompactValue::F64(f64::INFINITY), "INF 直转 F64");

    let mut m = HashMap::new();
    m.insert("v".to_string(), json!("1.5"));
    let row = hashmap_to_row(1, &m, &names, &types);
    assert_eq!(row.values[1], CompactValue::F64(1.5), "v 列字符串 '1.5' 直转 F64");
    // I64 列不受矫正影响；缺失列补 Null
    assert_eq!(row.values[0], CompactValue::Null, "map 缺 id 列 → Null");
}

/// 非法 F64 文本保留原字符串（宽松口径，不 panic）
#[test]
fn hashmap_to_row_bad_f64_text_kept_as_string() {
    let graph = registry_with_f64_col();
    let names = get_field_names("floats", &graph);
    let types = get_field_types("floats", &graph);
    let mut m = HashMap::new();
    m.insert("v".to_string(), json!("not-a-number"));
    let row = hashmap_to_row(0, &m, &names, &types);
    assert_eq!(row.values[1], CompactValue::String("not-a-number".into()));
}

/// 空表 schema：字段名从 map 键推导（无类型矫正）
#[test]
fn hashmap_to_row_empty_schema_derives_names() {
    let empty_names: Arc<Vec<String>> = Arc::new(vec![]);
    let empty_types: Arc<Vec<FieldType>> = Arc::new(vec![]);
    let mut m = HashMap::new();
    m.insert("b".to_string(), json!(2));
    m.insert("a".to_string(), json!(1));
    let row = hashmap_to_row(5, &m, &empty_names, &empty_types);
    assert!(row.field_names.contains(&"a".to_string()));
    assert!(row.field_names.contains(&"b".to_string()));
    assert_eq!(row.values.len(), row.field_names.len());
}

/// extract_field_from_json：顶层字段提取 / 非对象 / 坏 JSON / 缺字段
#[test]
fn extract_field_from_json_paths() {
    let bytes = br#"{"a": 1, "b": {"c": 2}}"#;
    assert_eq!(extract_field_from_json(bytes, "a"), Some(json!(1)));
    assert_eq!(extract_field_from_json(bytes, "b"), Some(json!({"c": 2})));
    assert_eq!(extract_field_from_json(bytes, "zz"), None);
    assert_eq!(extract_field_from_json(b"[1,2]", "a"), None, "非对象");
    assert_eq!(extract_field_from_json(b"not json", "a"), None);
}
