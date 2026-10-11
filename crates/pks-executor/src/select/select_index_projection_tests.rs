//! 57-🔴-9 回归锚：索引在场的 SELECT 投影列丢失（2026-10-11 实锤）。
//!
//! 现象（sqlite index/view/10000/slt_good_0.test:30155，v6 账本 50 条）：
//! `SELECT pk FROM tab0 WHERE col3 > 34542` 引擎返回整行 7 列
//! （45,780 值 = 6,540 行 × 7），投影列集整体丢失。SQLite 真库前缀重放
//! hash == 语料 pinned ≠ 引擎 got（B45 三态铁证 18 条单列 + 32 双列同根因）。
//!
//! 本文件走**完整 DsqpExecutor.select** 路径（与 SLT runner 同入口），
//! 守护投影在索引命中（probe_range / probe / GSI）后仍然生效。

use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType, IndexKeyPart, IndexMeta};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// 复刻 SLT 形态：tab(pk PK, c0 INT, c1 FLOAT, c2 TEXT, c3 INT, c4 FLOAT, c5 TEXT)
/// + idx(c3) 索引 + `WHERE c3 > K` 范围过滤 + 单列投影 `SELECT pk`。
fn tab_entity() -> EntityDef {
    EntityDef {
        table_name: "tab".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "c0".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "c1".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "c2".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c3".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "c4".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "c5".into(), field_type: FieldType::String, ..Default::default() },
        ],
        indexes: {
            let mut m = HashMap::new();
            let meta = IndexMeta {
                name: "idx_c3".into(),
                table: "tab".into(),
                keys: vec![IndexKeyPart::Column("c3".into())],
                unique: false,
                include: vec![],
                predicate: None,
                using: None,
                with_options: HashMap::new(),
                concurrently: false,
            };
            m.insert(meta.name.clone(), meta);
            m
        },
        ..Default::default()
    }
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn executor_with_tab(dir: &Path, rows: i64) -> DsqpExecutor {
    let storage = Arc::new(PaxBackend::new_with_wal(dir).expect("new_with_wal"));
    let e = DsqpExecutor::new(Arc::clone(&storage) as Arc<dyn StorageBackend>)
        .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        ))));
    let ent = tab_entity();
    e.entity_graph.insert("tab".into(), ent.clone());
    let _ = storage.create_table(&ent);
    for i in 0..rows {
        StorageBackend::insert_binary(
            &*storage,
            "tab",
            i,
            &[
                CompactValue::I64(i),          // pk
                CompactValue::I64(i * 10),     // c0
                CompactValue::F64(i as f64),   // c1
                CompactValue::String(format!("s{i}")), // c2
                CompactValue::I64(i),          // c3（=pk，范围可控）
                CompactValue::F64(i as f64),   // c4
                CompactValue::String(format!("t{i}")), // c5
            ],
        )
        .unwrap();
    }
    e
}

fn select_req(c3_filter: Value, cols: Vec<&str>) -> DsqpRequest {
    let mut filters = HashMap::new();
    // Mongo 风格范围算子对象（translator_filters 出口形态：{"$gt": K}）
    filters.insert("c3".to_string(), c3_filter);
    let mut fields = HashMap::new();
    fields.insert("tab".to_string(), cols.into_iter().map(String::from).collect());
    DsqpRequest {
        operation: crate::protocol::DsqpOperation::Select,
        table: "tab".into(),
        filters,
        fields,
        ..Default::default()
    }
}

/// 断言 1（主锚）：范围命中 probe_range 后单列投影仍生效——
/// `SELECT pk FROM tab WHERE c3 > K` 每行只有 pk 一个键。
#[test]
fn indexed_range_select_single_column_keeps_projection() {
    let dir = tempfile::tempdir().unwrap();
    let rows = 200i64;
    let e = executor_with_tab(dir.path(), rows);
    as_admin(&e, |e| {
        let resp: DsqpResponse = e.execute(&select_req(json!({ "$gt": rows - 20 }), vec!["pk"])).expect("select");
        assert_eq!(resp.status, "success");
        // rows=200 → pk 0..199；c3 > 180 ⇒ pk 181..199 = 19 行
        assert_eq!(resp.data.len(), 19, "命中行数：c3 > {} 应 19 行", rows - 20);
        for row in &resp.data {
            assert_eq!(row.len(), 1, "57-🔴-9 投影丢失复现：行应为单列 pk，实得 {row:?}");
            assert!(row.contains_key("pk"), "行键应含 pk：{row:?}");
        }
        let mut pks: Vec<i64> = resp
            .data
            .iter()
            .map(|r| r.get("pk").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        pks.sort_unstable();
        let expect: Vec<i64> = (rows - 19..rows).collect();
        assert_eq!(pks, expect, "pk 值集应为命中行 key");
    })
}

/// 断言 2（双列形态，32 条同根因）：`SELECT pk, c0 FROM tab WHERE c3 > K`。
#[test]
fn indexed_range_select_two_columns_keeps_projection() {
    let dir = tempfile::tempdir().unwrap();
    let rows = 200i64;
    let e = executor_with_tab(dir.path(), rows);
    as_admin(&e, |e| {
        let resp: DsqpResponse = e.execute(&select_req(json!({ "$gt": rows - 10 }), vec!["pk", "c0"])).expect("select");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data.len(), 9);
        for row in &resp.data {
            assert_eq!(row.len(), 2, "57-🔴-9 双列投影丢失复现：应只有 pk+c0，实得 {row:?}");
            assert!(row.contains_key("pk") && row.contains_key("c0"), "行键应恰为 pk+c0：{row:?}");
        }
    })
}

/// 断言 3：等值形态（probe 哈希路径 / GSI 点查）同守护。
#[test]
fn indexed_equality_select_single_column_keeps_projection() {
    let dir = tempfile::tempdir().unwrap();
    let e = executor_with_tab(dir.path(), 50);
    as_admin(&e, |e| {
        let resp: DsqpResponse = e.execute(&select_req(json!(7), vec!["pk"])).expect("select");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data.len(), 1);
        let row = &resp.data[0];
        assert_eq!(row.len(), 1, "等值命中行应单列：{row:?}");
        assert_eq!(row.get("pk").and_then(|v| v.as_i64()), Some(7));
    })
}
