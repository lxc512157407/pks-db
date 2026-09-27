//! update_operator_matrix_tests（自 update.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// 4 行表：id 1-4，v = id*10（10/20/30/40），grp a/a/b/b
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
        table_name: "um".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "grp".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("um".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    for i in 1..=4i64 {
        let _ = e.storage.replace_binary(
            "um",
            i,
            &[
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::I64(i * 10),
                pks_common::value::CompactValue::SmallStr(
                    pks_common::value::SmallStr::new(if i <= 2 { "a" } else { "b" }).unwrap(),
                ),
            ],
        );
    }
    e
}

fn upd(filters: HashMap<String, Value>, data: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: "um".into(),
        via: HashMap::new(),
        data,
        filters,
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

fn rows(e: &DsqpExecutor) -> Vec<(i64, i64, String)> {
    e.storage
        .scan("um")
        .unwrap()
        .into_iter()
        .map(|r| {
            (
                r.values[0].to_json_value().as_i64().unwrap_or(0),
                r.values[1].to_json_value().as_i64().unwrap_or(0),
                r.values[2].to_json_value().as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

#[test]
fn mul_operator() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("id".to_string(), json!(3))]),
                json!({"v": {"$mul": 3}}),
            ))
            .expect("$mul");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert!(rows(e).iter().any(|(id, v, _)| *id == 3 && *v == 90), "30*3=90");
    })
}

#[test]
fn inc_negative_and_set_same_payload() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("id".to_string(), json!(1))]),
                json!({"v": {"$inc": -7}}),
            ))
            .expect("$inc 负向");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert!(rows(e).iter().any(|(id, v, _)| *id == 1 && *v == 3), "10-7=3");
        // set 同 payload：显式 set 语义直覆
        let resp = e
            .execute(&upd(
                HashMap::from([("id".to_string(), json!(1))]),
                json!({"v": {"$set": 55}}),
            ))
            .expect("$set");
        assert!(resp.error.is_none());
        assert!(rows(e).iter().any(|(id, v, _)| *id == 1 && *v == 55));
    })
}

#[test]
fn multi_field_update_single_request() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("id".to_string(), json!(2))]),
                json!({"v": 200, "grp": "c"}),
            ))
            .expect("双字段");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert!(rows(e).iter().any(|(id, v, g)| *id == 2 && *v == 200 && g == "c"));
    })
}

#[test]
fn range_filter_updates_matching_rows_only() {
    // v >= 30 命中 id 3,4：两行都改，id 1,2 不动
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("v".to_string(), json!({"$gte": 30}))]),
                json!({"grp": "z"}),
            ))
            .expect("范围更新");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let rs = rows(e);
        assert!(rs.iter().filter(|(_, _, g)| g == "z").count() == 2, "两行改组");
        assert!(rs.iter().all(|(id, _, g)| if *id <= 2 { g == "a" } else { g == "z" }));
    })
}

#[test]
fn group_filter_multi_row_update() {
    // grp=a 双行 $inc
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("grp".to_string(), json!("a"))]),
                json!({"v": {"$inc": 1}}),
            ))
            .expect("组更新");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let rs = rows(e);
        assert!(rs.iter().any(|(id, v, _)| *id == 1 && *v == 11));
        assert!(rs.iter().any(|(id, v, _)| *id == 2 && *v == 21));
    })
}

#[test]
fn update_unknown_field_behavior() {
    // 未知字段：产品行为锁定（不 panic，error 或忽略由实现定）
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("id".to_string(), json!(1))]),
                json!({"ghost_field": 5}),
            ))
            .expect("不 panic");
        let _ = &resp;
        assert_eq!(rows(e).len(), 4, "行数不变");
    })
}

#[test]
fn update_unknown_table_error() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = upd(HashMap::from([("id".to_string(), json!(1))]), json!({"v": 1}));
        r.table = "no_such_table".into();
        // 产品契约：未知表在闸门前即 Err（TableNotFound），非 error 响应
        let err = e.execute(&r).expect_err("未知表 Err");
        assert!(format!("{err}").contains("no_such_table"), "TableNotFound: {err}");
    })
}

#[test]
fn compound_filter_gt_and_lt_window() {
    // 10 < v < 40 命中 id 2,3
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd(
                HashMap::from([("v".to_string(), json!({"$gt": 10, "$lt": 40}))]),
                json!({"grp": "w"}),
            ))
            .expect("窗口更新");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let rs = rows(e);
        assert!(rs.iter().filter(|(_, _, g)| g == "w").count() == 2, "窗口内两行");
    })
}

/// 2026-09-26 回归锚（MTR 语料三分法 55 处读侧炸选的写入侧根因）：
/// UPDATE 显式置 NULL 到 NOT NULL 列必须拒绝——此前静默落库，存量 NULL
/// 与 schema 非 null 声明冲突，后续任意 SELECT 物化即炸
/// "declared as non-nullable but contains null values"（INSERT 侧
/// 2026-09-08 已修，UPDATE 侧本次补齐，措辞与 insert 侧一致）。
#[test]
fn update_rejects_explicit_null_on_not_null_column() {
    use pks_bitcask::bitcask_backend::BitcaskBackend;
    let storage = Arc::new(BitcaskBackend::open_memory().unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "nn".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            // 显式 nullable: false——Default 是 true，不能省
            FieldDef { name: "v".into(), field_type: FieldType::I64, nullable: false, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("nn".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    let _ = e.storage.replace_binary(
        "nn",
        1,
        &[
            pks_common::value::CompactValue::I64(1),
            pks_common::value::CompactValue::I64(10),
        ],
    );

    // 违约：SET v = NULL → 拒绝（错误措辞与 INSERT 侧一致）
    let resp = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || {
            e.execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "nn".into(),
                via: HashMap::new(),
                data: json!({"v": null}),
                filters: HashMap::from([("id".to_string(), json!(1))]),
                ..Default::default()
            })
            .expect("执行不 panic")
        },
    );
    assert_eq!(resp.status, "error", "显式 NULL 到 NOT NULL 列应被拒绝");
    assert!(
        resp.error
            .as_deref()
            .unwrap_or("")
            .contains("NOT NULL constraint failed: nn.v"),
        "错误措辞应对齐 insert 侧: {:?}",
        resp.error
    );

    // 正例：合法值更新不受影响
    let ok = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || {
            e.execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "nn".into(),
                via: HashMap::new(),
                data: json!({"v": 42}),
                filters: HashMap::from([("id".to_string(), json!(1))]),
                ..Default::default()
            })
            .unwrap()
        },
    );
    assert!(ok.error.is_none(), "合法更新不应报错: {:?}", ok.error);
}

/// 2026-09-26 同族缝回归：PUT（整行替换）缺 NOT NULL 列 = 替换后短行
/// （读侧补 Null 即炸），同违约拒绝。
#[test]
fn update_put_missing_not_null_column_rejected() {
    use pks_bitcask::bitcask_backend::BitcaskBackend;
    let storage = Arc::new(BitcaskBackend::open_memory().unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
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
    let _ = e.storage.replace_binary(
        "nn",
        1,
        &[
            pks_common::value::CompactValue::I64(1),
            pks_common::value::CompactValue::I64(10),
        ],
    );

    let put_req = |data: serde_json::Value| DsqpRequest {
        operation: DsqpOperation::Update,
        table: "nn".into(),
        via: HashMap::new(),
        update_mode: crate::protocol::UpdateMode::Put,
        data,
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    };

    // 违约：PUT 只带 id 缺 v → 整行替换后 v 落 NULL，拒绝
    let resp = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || e.execute(&put_req(json!({"id": 1}))).expect("执行不 panic"),
    );
    assert_eq!(resp.status, "error", "PUT 缺 NOT NULL 列应被拒绝");
    assert!(
        resp.error
            .as_deref()
            .unwrap_or("")
            .contains("missing column in PUT replace"),
        "错误应标明 PUT 缺列: {:?}",
        resp.error
    );

    // 正例：PUT 全列 → 正常
    let ok = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || e.execute(&put_req(json!({"id": 1, "v": 33}))).unwrap(),
    );
    assert!(ok.error.is_none(), "PUT 全列不应报错: {:?}", ok.error);
}
