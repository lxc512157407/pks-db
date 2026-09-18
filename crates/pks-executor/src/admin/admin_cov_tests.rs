//! admin/mod.rs 补缺单元测试（plan41.1 P0 批次H：metrics + 工单管理 +
//! 共享动作层分发矩阵 + 建表 registrar 面）。
//!
//! admin_route_tests 已盖 disabled/缺 action/非超管/list_tables；本文件补
//! execute_metrics 快照字段、approval ticket 三动作生命周期、intent 策略
//! set/get + label 双形态、dispatch_admin_action 直调矩阵（unknown/
//! executor-bound 拒绝/legacy stats 别名/create_table 参数校验）。

use super::actions;
use super::dispatch_admin_action;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use dashmap::DashMap;
use pks_common::entity::EntityDef;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    DsqpExecutor::new(storage).with_admin_enabled(true)
}

fn admin_req(action: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Admin,
        data,
        action: Some(action.into()),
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

// ===== execute_metrics =====

#[test]
fn metrics_snapshot_row_fields() {
    let e = executor();
    let resp = e.execute_metrics(&admin_req("metrics", json!({}))).unwrap();
    assert_eq!(resp.status, "ok");
    assert_eq!(resp.operation, "metrics");
    let row = &resp.data[0];
    assert!(row.contains_key("query_count"));
    assert!(row.contains_key("error_count"));
    assert!(row.contains_key("total_latency_us"));
    assert!(row.contains_key("avg_latency_us"));
    assert!(row.contains_key("cache_entries"));
    assert!(row.contains_key("cache_total_hits"));
    assert!(row.contains_key("cache_hit_rate"));
    // 无延迟数据时无分位数字段（find 不命中不插入）
    assert!(!row.contains_key("p50_latency_us"));
}

// ===== approval ticket 三动作（executor 侧）=====

#[test]
fn approval_ticket_lifecycle_via_admin() {
    let e = executor();
    as_admin(&e, |e| {
        // set：upsert 语义
        let resp = e
            .execute_admin(&admin_req(
                actions::SET_APPROVAL_TICKET,
                json!({"ticket_id": "AP-9", "token": "tok", "allowed_why": "data_migration", "max_rows": 10, "subject": "alice"}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data[0].get("ticket_id"), Some(&json!("AP-9")));
        // list：不回显 token
        let list = e.execute_admin(&admin_req(actions::LIST_APPROVAL_TICKETS, json!({}))).unwrap();
        assert_eq!(list.data[0].get("count"), Some(&json!(1)));
        let s = serde_json::to_string(&list.data).unwrap();
        assert!(!s.contains("tok"), "管理面枚举不得回显 token: {s}");
        // revoke：存在 found=true
        let rv = e.execute_admin(&admin_req(actions::REVOKE_APPROVAL_TICKET, json!({"ticket_id": "AP-9"}))).unwrap();
        assert_eq!(rv.data[0].get("found"), Some(&json!(true)));
        // revoke：幂等，不存在 found=false
        let rv2 = e.execute_admin(&admin_req(actions::REVOKE_APPROVAL_TICKET, json!({"ticket_id": "AP-9"}))).unwrap();
        assert_eq!(rv2.data[0].get("found"), Some(&json!(false)));
    })
}

#[test]
fn approval_ticket_empty_fields_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        // 空串拒（全字段在场但 ticket_id/token 为空）
        let err = e
            .execute_admin(&admin_req(
                actions::SET_APPROVAL_TICKET,
                json!({"ticket_id": "", "token": "", "allowed_why": null, "max_rows": 0, "subject": null}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("must not be empty"), "{err}");
        // 非法形状（缺 ticket_id 字段）反序列化失败
        let err2 = e
            .execute_admin(&admin_req(actions::SET_APPROVAL_TICKET, json!({"foo": 1})))
            .unwrap_err();
        assert!(err2.to_string().contains("反序列化失败"), "{err2}");
    })
}

// ===== intent 策略与标签 =====

#[test]
fn intent_policy_set_get_and_label_forms() {
    let e = executor();
    as_admin(&e, |e| {
        // set_intent_policy：旧策略 None → 新策略回显
        let resp = e
            .execute_admin(&admin_req(
                actions::SET_INTENT_POLICY,
                json!({"table": "orders", "policy": {"intent_labels": ["bulk_delete"], "label_cap": 8}}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        assert_eq!(resp.data[0].get("table"), Some(&json!("orders")));
        // get_intent_policy 回读
        let get = e.execute_admin(&admin_req(actions::GET_INTENT_POLICY, json!({"table": "orders"}))).unwrap();
        assert_eq!(get.status, "success");
        // add_intent_label：字符串形态
        let add = e.execute_admin(&admin_req(actions::ADD_INTENT_LABEL, json!({"table": "orders", "label": "purge_old"}))).unwrap();
        assert_eq!(add.status, "success", "{:?}", add.error);
        // add_intent_label：对象形态（label_id）
        let add2 = e.execute_admin(&admin_req(actions::ADD_INTENT_LABEL, json!({"table": "orders", "label": {"label_id": "drop_table"}}))).unwrap();
        assert_eq!(add2.status, "success", "{:?}", add2.error);
        // 非法标签拒（大写）
        let bad = e.execute_admin(&admin_req(actions::ADD_INTENT_LABEL, json!({"table": "orders", "label": "BadLabel"})));
        assert!(bad.is_err(), "非法标签必须拒绝");
        // revoke_intent_label
        let rv = e.execute_admin(&admin_req(actions::REVOKE_INTENT_LABEL, json!({"table": "orders", "label": "purge_old"}))).unwrap();
        assert_eq!(rv.status, "success", "{:?}", rv.error);
    })
}

// ===== backup 经 admin 通道的路径校验 =====

#[test]
fn admin_backup_missing_path_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let err = e
            .execute_admin(&admin_req(actions::BACKUP, json!({})))
            .unwrap_err();
        assert!(err.to_string().contains("path"), "{err}");
    })
}

// ===== execute_admin 建表：registrar 落 entity_graph =====

#[test]
fn admin_create_table_registers_entity() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute_admin(&admin_req(
                actions::CREATE_TABLE,
                json!({
                    "table_name": "admin_t",
                    "fields": [
                        {"name": "id", "field_type": "i64", "primary_key": true},
                        {"name": "note", "field_type": "string", "nullable": true},
                        {"name": "payload", "field_type": "json"}
                    ]
                }),
            ))
            .unwrap();
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        // registrar 生效：entity_graph 可见（verify/点号推断依赖）
        assert!(e.get_entity("admin_t").is_some(), "admin 建表必须注册 entity_graph");
        let fields = &e.get_entity("admin_t").unwrap().fields;
        assert_eq!(fields.len(), 3);
        // JSON 别名 → Json 字段
        assert!(fields.iter().any(|f| f.name == "payload"));
    })
}

// ===== dispatch_admin_action 直调矩阵 =====

#[test]
fn dispatch_action_unknown_and_executor_bound_rejections() {
    let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    // unknown action：错误信息含全部合法动作清单
    let err = dispatch_admin_action(&storage, "no_such_action", &json!({}), None).unwrap_err();
    let s = err.to_string();
    assert!(s.contains("unknown admin action"), "{s}");
    assert!(s.contains(actions::LIST_TABLES), "提示含动作清单: {s}");
    // backup/restore：必须走 executor-bound 路径
    for a in [actions::BACKUP, actions::RESTORE] {
        let err = dispatch_admin_action(&storage, a, &json!({}), None).unwrap_err();
        assert!(err.to_string().contains("executor-bound"), "{a}: {err}");
    }
    // 工单三动作：静态分发层显式拒绝
    for a in [
        actions::SET_APPROVAL_TICKET,
        actions::REVOKE_APPROVAL_TICKET,
        actions::LIST_APPROVAL_TICKETS,
    ] {
        let err = dispatch_admin_action(&storage, a, &json!({}), None).unwrap_err();
        assert!(err.to_string().contains("executor-bound") || err.to_string().contains("intent_gate"), "{a}: {err}");
    }
}

#[test]
fn dispatch_action_stats_aliases_and_create_table_validation() {
    let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    // stats / get_stats 双形态兼容
    for a in ["stats", actions::GET_STATS] {
        let resp = dispatch_admin_action(&storage, a, &json!({}), None).unwrap();
        assert_eq!(resp.status, "success", "{a}");
    }
    // create_table 参数校验矩阵
    let err = dispatch_admin_action(&storage, actions::CREATE_TABLE, &json!({}), None).unwrap_err();
    assert!(err.to_string().contains("table_name"), "{err}");
    let err2 = dispatch_admin_action(
        &storage,
        actions::CREATE_TABLE,
        &json!({"table_name": "t"}),
        None,
    )
    .unwrap_err();
    assert!(err2.to_string().contains("fields"), "{err2}");
    let err3 = dispatch_admin_action(
        &storage,
        actions::CREATE_TABLE,
        &json!({"table_name": "t", "fields": [{"name": "a", "field_type": "weird"}]}),
        None,
    )
    .unwrap_err();
    assert!(err3.to_string().contains("unknown field_type"), "{err3}");
    // 带 registrar 的成功路径
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let registrar = |entity: &EntityDef| {
        graph.insert(entity.table_name.clone(), entity.clone());
    };
    let resp = dispatch_admin_action(
        &storage,
        actions::CREATE_TABLE,
        &json!({"table_name": "reg_t", "fields": [{"name": "id", "field_type": "int64", "primary_key": true}]}),
        Some(&registrar),
    )
    .unwrap();
    assert_eq!(resp.status, "success");
    assert!(graph.contains_key("reg_t"), "registrar 闭包被调用");
}
