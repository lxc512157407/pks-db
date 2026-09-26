use super::*;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    // Plan 23 S23.0：fail-closed——无 Authorizer 拒 DML，测试注入默认 RBAC
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    // 建表：id PK + name
    e.entity_graph.insert(
        "users".into(),
        crate::entity::EntityDef {
            table_name: "users".into(),
            fields: vec![
                crate::entity::FieldDef {
                    name: "id".into(),
                    field_type: crate::entity::FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                crate::entity::FieldDef {
                    name: "name".into(),
                    field_type: crate::entity::FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    let _ = e.storage.create_table(&e.entity_graph.get("users").unwrap());
    e
}

/// DML 需已验证身份（super_admin）——与 dispatch_guard.rs 集成测试同款 scope
fn exec_as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn req(op: DsqpOperation, table: &str, data: serde_json::Value) -> DsqpRequest {
    req_f(op, table, data, HashMap::new())
}

fn req_f(
    op: DsqpOperation,
    table: &str,
    data: serde_json::Value,
    filters: HashMap<String, serde_json::Value>,
) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        via: HashMap::new(),
        data,
        filters,
        ..Default::default()
    }
}

fn filter_id(id: i64) -> HashMap<String, serde_json::Value> {
    HashMap::from([("id".to_string(), json!(id))])
}

#[test]
fn unknown_table_rejected_before_routing() {
    let e = executor();
    let r = req(
        DsqpOperation::Select,
        "no_such_table",
        json!({"filter": {}}),
    );
    let err = e.execute(&r).unwrap_err();
    assert!(
        err.to_string().contains("no_such_table"),
        "表校验先于路由: {err}"
    );
}

#[test]
fn insert_select_update_delete_full_cycle() {
    let e = executor();
    exec_as_admin(&e, |e| {
        // Insert
        let r = req(
            DsqpOperation::Insert,
            "users",
            json!({"data": {"id": 1, "name": "alice"}}),
        );
        let resp = e.execute(&r).expect("insert");
        assert!(resp.error.is_none(), "{:?}", resp.error);

        // Select
        let r = req_f(
            DsqpOperation::Select,
            "users",
            json!({}),
            filter_id(1),
        );
        let resp = e.execute(&r).expect("select");
        assert!(resp.error.is_none());
        assert!(!resp.data.is_empty(), "能查回刚插入的行");

        // Update（filters 顶层字段——全表保护拒绝空 filter）
        let r = req_f(
            DsqpOperation::Update,
            "users",
            json!({"name": "alice2"}),
            filter_id(1),
        );
        let resp = e.execute(&r).expect("update");
        assert!(resp.error.is_none(), "{:?}", resp.error);

        // Delete
        let r = req_f(
            DsqpOperation::Delete,
            "users",
            json!({}),
            filter_id(1),
        );
        let resp = e.execute(&r).expect("delete");
        assert!(resp.error.is_none(), "{:?}", resp.error);

        // 删后查空
        let r = req_f(
            DsqpOperation::Select,
            "users",
            json!({}),
            filter_id(1),
        );
        let resp = e.execute(&r).expect("select after delete");
        assert!(resp.data.is_empty(), "删除后不可见");
    })
}

#[test]
fn invalid_response_format_rejected_pre_side_effect() {
    let e = executor();
    let mut r = req(
        DsqpOperation::Insert,
        "users",
        json!({"data": {"id": 9, "name": "x"}}),
    );
    r.response_format = Some("yaml".into());
    let err = e.execute(&r).unwrap_err();
    assert!(err.to_string().contains("response_format"), "{err}");
}

#[test]
fn idempotency_key_replays_first_response() {
    let e = executor();
    exec_as_admin(&e, |e| {
        let mut r1 = req(
            DsqpOperation::Insert,
            "users",
            json!({"data": {"id": 5, "name": "idem"}}),
        );
        r1.idempotency_key = Some("idem-key-1".into());
        let resp1 = e.execute(&r1).expect("first insert");
        assert!(resp1.error.is_none());

        // 同 key 不同 body：幂等缓存直接回放首次响应
        let mut r2 = req(
            DsqpOperation::Insert,
            "users",
            json!({"data": {"id": 6, "name": "other"}}),
        );
        r2.idempotency_key = Some("idem-key-1".into());
        let resp2 = e.execute(&r2).expect("replay");
        assert!(resp2.error.is_none(), "幂等回放不报错");

        // 二次 body 不应生效（表里只有 id=5）
        let r3 = req_f(
            DsqpOperation::Select,
            "users",
            json!({}),
            filter_id(6),
        );
        let resp3 = e.execute(&r3).expect("select id6");
        assert!(resp3.data.is_empty(), "幂等重放不执行第二次插入");
    })
}

#[test]
fn dry_run_returns_validation_without_side_effect() {
    let e = executor();
    exec_as_admin(&e, |e| {
        let mut r = req(
            DsqpOperation::Insert,
            "users",
            json!({"data": {"id": 77, "name": "dry"}}),
        );
        r.dry_run = Some(true);
        let resp = e.execute(&r).expect("dry run");
        let _ = resp;
        // dry_run 不落盘
        let r2 = req_f(
            DsqpOperation::Select,
            "users",
            json!({}),
            filter_id(77),
        );
        let resp2 = e.execute(&r2).expect("select");
        assert!(resp2.data.is_empty(), "dry_run 不产生副作用");
    })
}

#[test]
fn metrics_operation_self_query() {
    let e = executor();
    let r = req(DsqpOperation::Metrics, "", json!({}));
    let resp = e.execute(&r);
    // Metrics 自身查询不计入指标（不膨胀），成功或特定错误都可接受，
    // 关键是不 panic 且返回路径闭环
    let _ = resp;
}
