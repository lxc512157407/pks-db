//! insert_deep_tests（自 insert.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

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
        table_name: "ins".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("ins".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn ins_req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: "ins".into(),
        via: HashMap::new(),
        data,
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

#[test]
fn insert_array_form_bulk() {
    let e = executor();
    as_admin(&e, |e| {
        // data 数组形态：3 行批量
        let r = ins_req(
            DsqpOperation::Insert,
            json!([{"id": 1, "v": 10}, {"id": 2, "v": 20}, {"id": 3, "v": 30}]),
        );
        let resp = e.execute(&r).expect("数组批量");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("ins").unwrap().len(), 3);
    })
}

#[test]
fn insert_object_form_single() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(DsqpOperation::Insert, json!({"id": 9, "v": 99}));
        let resp = e.execute(&r).expect("对象单行");
        assert!(resp.error.is_none());
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
    })
}

#[test]
fn insert_duplicate_pk_rejected() {
    // 实际行为：同主键二插报 DuplicateKey（非覆盖——覆盖是 UPSERT 职责；
    // insert.rs 内注释"相同主键覆盖"与行为不符，台账备注注释过时）
    let e = executor();
    as_admin(&e, |e| {
        let r1 = ins_req(DsqpOperation::Insert, json!({"id": 5, "v": 1}));
        assert!(e.execute(&r1).is_ok());
        let r2 = ins_req(DsqpOperation::Insert, json!({"id": 5, "v": 2}));
        let err = e.execute(&r2).unwrap_err();
        assert!(err.to_string().contains("Duplicate primary key"), "{err}");
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "原行保留");
    })
}

#[test]
fn bulk_insert_limit_enforced() {
    let e = executor();
    as_admin(&e, |e| {
        // spec §10.3.4：单次 insert 上限 10000
        let rows: Vec<_> = (0..10_001)
            .map(|i| json!({"id": i, "v": i}))
            .collect();
        let r = ins_req(DsqpOperation::Insert, serde_json::Value::Array(rows));
        let err = e.execute(&r).unwrap_err();
        assert!(err.to_string().contains("exceeds limit"), "{err}");
    })
}

#[test]
fn upsert_insert_then_update_branches() {
    let e = executor();
    as_admin(&e, |e| {
        // 首次：不存在 → inserted 分支
        let r1 = ins_req(DsqpOperation::Upsert, json!({"id": 7, "v": 100}));
        let resp1 = e.execute(&r1).expect("upsert insert 分支");
        let s1 = serde_json::to_string(&resp1.data).unwrap();
        assert!(s1.contains("inserted"), "{s1}");

        // 二次：存在 → updated 分支（§2.1 wire 形态：主键在 data）
        let r2 = ins_req(DsqpOperation::Upsert, json!({"id": 7, "v": 200}));
        let resp2 = e.execute(&r2).expect("upsert update 分支");
        let s2 = serde_json::to_string(&resp2.data).unwrap();
        assert!(s2.contains("updated") || s2.contains("200"), "{s2}");
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "upsert 不增行");
    })
}

#[test]
fn bulk_upsert_routes() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(
            DsqpOperation::BulkUpsert,
            json!([{"id": 1, "v": 1}, {"id": 2, "v": 2}]),
        );
        let resp = e.execute(&r).expect("bulk upsert");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("ins").unwrap().len(), 2);
    })
}

#[test]
fn insert_empty_rows_ok() {
    let e = executor();
    as_admin(&e, |e| {
        // 空数组：Ok + total=0（不报错）
        let r = ins_req(DsqpOperation::Insert, json!([]));
        let resp = e.execute(&r).expect("空批");
        assert_eq!(resp.total, Some(0));
    })
}

// ── plan51 P1：自动提交直灌 insert_many_binary ────────────────────

/// 批内重复 key 显式拒绝（对齐 PG COPY FROM 默认语义）。
/// 构造手法：表无主键列 → prepare_row_for_insert 走 next_nopk_keys 恒新键，
/// 无法制造批内撞键；故走有 PK 表 + 两行同 id——ensure_pk_unique 只查
/// "键 vs 既有存储"，批内两行同 key 两次都放行，检查点落在
/// persist_insert_batch 的批内查重。
#[test]
fn p1_batch_duplicate_key_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(
            DsqpOperation::Insert,
            json!([{"id": 5, "v": 1}, {"id": 5, "v": 2}]),
        );
        let err = e.execute(&r).unwrap_err();
        assert!(
            err.to_string().contains("duplicate primary key 5"),
            "应报批内重复主键，实得：{err}"
        );
        // 整批拒绝：0 行落盘
        assert_eq!(e.storage.scan("ins").unwrap().len(), 0);
    })
}

/// 直灌路径正常写入 + 读回等价（值/行数与 JSON 路径一致）。
#[test]
fn p1_columnar_insert_roundtrip() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(
            DsqpOperation::Insert,
            json!([
                {"id": 1, "v": 10},
                {"id": 2, "v": 20},
                {"id": 3, "v": 30}
            ]),
        );
        let resp = e.execute(&r).expect("批量写入");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let rows = e.storage.scan("ins").unwrap();
        assert_eq!(rows.len(), 3);
        let mut by_key: Vec<(i64, i64)> = rows
            .iter()
            .map(|row| {
                let v = row
                    .values
                    .iter()
                    .zip(row.field_names.iter())
                    .find(|(_, n)| n.as_str() == "v")
                    .and_then(|(cv, _)| match cv {
                        crate::storage::pks_backend::CompactValue::I64(i) => Some(*i),
                        _ => None,
                    })
                    .unwrap_or(-1);
                (row.key, v)
            })
            .collect();
        by_key.sort();
        assert_eq!(by_key, vec![(1, 10), (2, 20), (3, 30)]);
    })
}

/// 对既有 key 的重复 insert 仍被 ensure_pk_unique 拒（上游关卡不受直灌影响）。
#[test]
fn p1_existing_key_still_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let _ = e
            .execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 10})))
            .unwrap();
        let err = e
            .execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 99})))
            .unwrap_err();
        assert!(
            err.to_string().contains("already exists"),
            "既有 key 应被 ensure_pk_unique 拒，实得：{err}"
        );
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
    })
}

/// 2026-09-26 回归锚（MTR 语料三分法 55 处读侧炸选同族）：NOT NULL 列
/// 缺列且无 DEFAULT 的 INSERT 此前静默落 NULL（存储短行读侧补 Null），
/// SELECT 物化即炸 non-nullable contains nulls——代码补齐 09-08 注释
/// 已声称的拒绝语义（注释撒谎同款翻车）。
#[test]
fn insert_missing_not_null_without_default_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        // 追加 NOT NULL 无 DEFAULT 列的表（harness 的 ins.v 是 nullable）
        let entity = EntityDef {
            table_name: "nn".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, nullable: false, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("nn".into(), entity.clone());
        let _ = e.storage.create_table(&entity);

        // 违约：缺 v 列（无 DEFAULT）→ 拒绝
        let err = e
            .execute(&ins_req_t("nn", json!({"id": 1})))
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("NOT NULL constraint failed: nn.v"),
            "缺列无 DEFAULT 应被拒，实得：{err}"
        );

        // 正例：带全列 → 正常
        let resp = e
            .execute(&ins_req_t("nn", json!({"id": 1, "v": 7})))
            .unwrap();
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("nn").unwrap().len(), 1);
    })
}

fn ins_req_t(table: &str, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        via: HashMap::new(),
        data,
        ..Default::default()
    }
}

// 显式事务分支（buffer_insert 工作集缓冲）代码未动，
// 既有 insert_txn / OCC 深测覆盖，不重复造测试。
