//! select_gsi 单元测试（plan41.1 P0 批次C：零内嵌测试清偿）。
//!
//! 覆盖：gsi_record_ptr 编码契约（G3 负 key 不索引 / 48 位掩码）、
//! build_gsi_records 行提取（id/_id 跳过 / 字符串与数值双形态）、
//! executor 级 gsi_update/gsi_remove/gsi_mark_initialized/ensure 冷启动重建。

use super::{build_gsi_records, gsi_record_ptr};
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::Row;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ===== gsi_record_ptr 编码契约 =====

#[test]
fn record_ptr_zero_and_positive() {
    assert_eq!(gsi_record_ptr(0), Some(0));
    assert_eq!(gsi_record_ptr(42), Some(42));
    assert_eq!(gsi_record_ptr(i48_max()), Some(i48_max() as u64));
}

#[test]
fn record_ptr_negative_not_indexed() {
    // G3：负 key 不进 GSI（None），防钳位共享 ptr=0 误删
    assert_eq!(gsi_record_ptr(-1), None);
    assert_eq!(gsi_record_ptr(i64::MIN), None);
}

#[test]
fn record_ptr_48bit_mask() {
    // 超出 48 位的 key 掩码截断（低 48 位保留）
    let big: i64 = (1i64 << 50) + 7;
    assert_eq!(gsi_record_ptr(big), Some(7));
}

fn i48_max() -> i64 {
    (1i64 << 48) - 1 // 0x0000_FFFF_FFFF_FFFF（低 48 位全 1）
}

// ===== build_gsi_records 行提取 =====

fn row_with(key: i64, fields: Vec<(&str, Value)>) -> Row {
    let names: Vec<String> = fields.iter().map(|(f, _)| f.to_string()).collect();
    let map: HashMap<String, Value> = fields
        .into_iter()
        .map(|(f, v)| (f.to_string(), v))
        .collect();
    Row::from_hashmap(key, map, &names)
}

#[test]
fn build_records_skips_id_fields() {
    let row = row_with(5, vec![("id", json!(5)), ("_id", json!("x")), ("status", json!("active"))]);
    let records = build_gsi_records("t", &row);
    let fields: Vec<&str> = records.iter().map(|(f, _, _, _)| f.as_str()).collect();
    assert_eq!(fields, vec!["t::status"], "id/_id 必须跳过，field 键带表前缀");
    assert_eq!(records[0].1, "active");
    assert_eq!(records[0].2, None, "字符串值无数值形态");
    assert_eq!(records[0].3, 5, "ptr = key");
}

#[test]
fn build_records_numeric_dual_form() {
    let row = row_with(3, vec![("age", json!(30))]);
    let records = build_gsi_records("t", &row);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].1, "30", "数值字符串形态 = json.to_string()");
    assert_eq!(records[0].2, Some(30.0), "数值形态进 range 索引");
}

#[test]
fn build_records_negative_key_empty() {
    // G3：负 key 行不产生任何记录
    let row = row_with(-5, vec![("status", json!("active"))]);
    assert!(build_gsi_records("t", &row).is_empty());
}

#[test]
fn build_records_missing_field_value_null_placeholder() {
    // from_hashmap 对声明但缺失的字段填 CompactValue::Null → build_gsi_records
    // 以字符串 "null" 入等值索引（产品行为钉死：声明即索引，值形态归一）
    let names = vec!["ghost".to_string()];
    let row = Row::from_hashmap(1, HashMap::new(), &names);
    let records = build_gsi_records("t", &row);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0, "t::ghost");
    assert_eq!(records[0].1, "null");
    assert_eq!(records[0].2, None, "Null 无数值形态，不进 range");
}

// 10-🟠-4：跨表同 key 行不得共享索引桶（A 表建索引后 B 表同 (field,value)
// 行混入 → probe_gsi 跨表 ptr → storage.get 各命中一次 → SELECT 行翻倍）
#[test]
fn gsi_field_key_isolates_tables() {
    use super::gsi_field_key;
    assert_eq!(gsi_field_key("upd_t", "grp"), "upd_t::grp");
    assert_eq!(gsi_field_key("upd_split", "grp"), "upd_split::grp");
    assert_ne!(gsi_field_key("upd_t", "grp"), gsi_field_key("upd_split", "grp"));
    // 表名含 "::" 的边界：前缀拼接保持唯一即可（查询侧同函数生成键，自洽）
    assert_eq!(gsi_field_key("a::b", "c"), "a::b::c");
}

// ===== executor 级 GSI 生命周期 =====

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn admin_insert(e: &DsqpExecutor, id: i64, status: &str) {
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || {
            let mut ins = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "tx".into(),
                data: json!({"id": id, "status": status}),
                ..Default::default()
            };
            ins.via = HashMap::new();
            e.execute(&ins).expect("admin insert");
        },
    );
}

#[test]
fn gsi_update_and_remove_roundtrip() {
    let e = executor();
    let row = row_with(7, vec![("status", json!("active"))]);
    e.gsi_update("tx", &row);
    assert_eq!(
        e.gsi.read().equality.lookup("tx::status", "active"),
        &[7],
        "gsi_update 落 equality 索引（键带表前缀）"
    );

    e.gsi_remove(7);
    assert!(
        e.gsi.read().equality.lookup("tx::status", "active").is_empty(),
        "gsi_remove 清除条目"
    );
    // 负 key remove：从未写入，无操作不 panic
    e.gsi_remove(-7);
}

#[test]
fn gsi_mark_initialized_and_ensure_shortcircuit() {
    let e = executor();
    admin_insert(&e, 1, "active");

    e.gsi_mark_initialized("tx");
    assert!(e.gsi.read().is_table_initialized("tx"));
    // 已初始化 → ensure 直接短路（不重建）
    e.ensure_global_secondary_index("tx").expect("ensure ok");
    assert!(
        e.gsi.read().equality.lookup("tx::status", "active").is_empty(),
        "短路路径不重建（写路径自维护语义）"
    );
}

#[test]
fn ensure_cold_start_rebuilds_from_storage() {
    let e = executor();
    admin_insert(&e, 1, "active");
    admin_insert(&e, 2, "archived");
    assert!(!e.gsi.read().is_table_initialized("tx"), "冷启动未初始化");
    assert!(e.gsi.read().total_entries() == 0);

    e.ensure_global_secondary_index("tx").expect("冷启动重建");
    let gsi = e.gsi.read();
    assert!(gsi.is_table_initialized("tx"));
    assert_eq!(gsi.equality.lookup("tx::status", "active"), &[1]);
    assert_eq!(gsi.equality.lookup("tx::status", "archived"), &[2]);
}
