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

// ===== admin ALTER 三动作（2026-09-29：DSQP 面补齐 schema 演进）=====
//
// 存储后端用 PaxBackend 真实路径（BitcaskBackend 的 alter_* 是 no-op 壳——
// schema 由 PaxBackend 维护，裸 bitcask 验不到存储层变更）。
// 语义对齐锚点：pks-engine/src/alter.rs（Plan52）+ pks-datafusion
// router/alter_table_tests（SQL 路径 8/8）。

/// PaxBackend 后端 + admin 建表 helper（fields 简写：name:type）
fn pax_executor() -> DsqpExecutor {
    let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
        Arc::new(pks_storage::pax_backend::PaxBackend::new());
    DsqpExecutor::new(storage).with_admin_enabled(true)
}

fn create_table_via_admin(
    e: &DsqpExecutor,
    table: &str,
    fields: &[(&str, &str)],
    relations: Option<Value>,
) {
    let mut args = json!({
        "table_name": table,
        "fields": fields
            .iter()
            .map(|(n, t)| json!({"name": n, "field_type": t}))
            .collect::<Vec<_>>(),
    });
    if let Some(rels) = relations {
        args["relations"] = rels;
    }
    as_admin(e, |e| {
        let resp = e
            .execute_admin(&admin_req(actions::CREATE_TABLE, args))
            .unwrap();
        assert_eq!(resp.status, "success", "create_table {table}: {:?}", resp.error);
    });
}

#[test]
fn admin_alter_add_column_happy_and_forced_nullable() {
    let e = pax_executor();
    create_table_via_admin(&e, "t1", &[("id", "int64"), ("name", "string")], None);

    as_admin(&e, |e| {
        // 普通 add column
        let resp = e
            .execute_admin(&admin_req(
                actions::ALTER_ADD_COLUMN,
                json!({"table_name": "t1", "field": {"name": "score", "field_type": "f64"}}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        assert_eq!(resp.data[0]["column"], "score");
        assert_eq!(resp.data[0]["forced_nullable"], false);
        // entity_graph 尾追加（Ref 作用域化：dashmap Ref 持 shard 读锁，
        // 跨下一次 execute_admin 的 get_mut 同 key 会同线程死锁）
        {
            let ent = e.entity_graph.get("t1").unwrap();
            assert_eq!(ent.fields.len(), 3);
            assert_eq!(ent.fields[2].name, "score");
        }

        // NOT NULL 无 DEFAULT → 强制 nullable（V3 短行补 Null 语义）
        let resp = e
            .execute_admin(&admin_req(
                actions::ALTER_ADD_COLUMN,
                json!({"table_name": "t1", "field": {"name": "tag", "field_type": "string", "nullable": false}}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data[0]["forced_nullable"], true, "NOT NULL 无 DEFAULT 必须降级");
        {
            let ent = e.entity_graph.get("t1").unwrap();
            assert!(ent.fields.iter().any(|f| f.name == "tag" && f.nullable));
        }
    });
}

#[test]
fn admin_alter_add_column_error_matrix() {
    let e = pax_executor();
    create_table_via_admin(&e, "t2", &[("id", "int64")], None);

    as_admin(&e, |e| {
        // 重复列名
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_ADD_COLUMN,
                json!({"table_name": "t2", "field": {"name": "id", "field_type": "int64"}}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        // 系统列名保留
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_ADD_COLUMN,
                json!({"table_name": "t2", "field": {"name": "_pks_uid", "field_type": "string"}}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("system column"), "{err}");
        // 表不存在
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_ADD_COLUMN,
                json!({"table_name": "nope", "field": {"name": "x", "field_type": "int64"}}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("not found") || err.to_string().contains("nope"), "{err}");
        // 非法 field_type（复用 create_table 的字段解析契约）
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_ADD_COLUMN,
                json!({"table_name": "t2", "field": {"name": "x", "field_type": "weird"}}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("unknown field_type"), "{err}");
    });
}

#[test]
fn admin_alter_rename_column_happy_and_errors() {
    let e = pax_executor();
    // t3.id 被 relation 引用（key → t4.id）；t3.name 未被引用
    create_table_via_admin(&e, "t4", &[("id", "int64")], None);
    create_table_via_admin(
        &e,
        "t3",
        &[("id", "int64"), ("name", "string")],
        Some(json!([{"target_table": "t4", "key": "id", "target_key": "id"}])),
    );

    as_admin(&e, |e| {
        // happy：未被引用的列可改名
        let resp = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_COLUMN,
                json!({"table_name": "t3", "old_name": "name", "new_name": "label"}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        // Ref 作用域化：跨下方 execute_admin 持有会死锁（dashmap 同 key get_mut）
        {
            let ent = e.entity_graph.get("t3").unwrap();
            assert!(ent.fields.iter().any(|f| f.name == "label"));
            assert!(!ent.fields.iter().any(|f| f.name == "name"));
        }

        // 被 relation 引用的列拒绝改名
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_COLUMN,
                json!({"table_name": "t3", "old_name": "id", "new_name": "id2"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("referenced by a relation"), "{err}");

        // 旧列不存在 / 新名冲突 / 系统列禁改
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_COLUMN,
                json!({"table_name": "t3", "old_name": "ghost", "new_name": "x"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("ghost"), "{err}");
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_COLUMN,
                json!({"table_name": "t3", "old_name": "label", "new_name": "id"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_COLUMN,
                json!({"table_name": "t3", "old_name": "_pks_uid", "new_name": "x"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("system column"), "{err}");
    });
}

#[test]
fn admin_alter_rename_table_happy_and_errors() {
    let e = pax_executor();
    create_table_via_admin(&e, "t5", &[("id", "int64")], None);
    create_table_via_admin(&e, "t6", &[("id", "int64")], None);

    as_admin(&e, |e| {
        // 自重命名 no-op（BATCH-23 语义）
        let resp = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_TABLE,
                json!({"table_name": "t5", "new_name": "t5"}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data[0]["renamed"], false);

        // happy：改名后旧键消失、新键在、entity.table_name 同步
        let resp = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_TABLE,
                json!({"table_name": "t5", "new_name": "t5_renamed"}),
            ))
            .unwrap();
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        assert!(!e.entity_graph.contains_key("t5"));
        {
            let ent = e.entity_graph.get("t5_renamed").unwrap();
            assert_eq!(ent.table_name, "t5_renamed");
        }

        // 新名已占用 / 旧表不存在
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_TABLE,
                json!({"table_name": "t5_renamed", "new_name": "t6"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("must be free"), "{err}");
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_TABLE,
                json!({"table_name": "ghost", "new_name": "ghost2"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("ghost"), "{err}");

        // 非法表名（路径遍历防护）
        let err = e
            .execute_admin(&admin_req(
                actions::ALTER_RENAME_TABLE,
                json!({"table_name": "t6", "new_name": "../escape"}),
            ))
            .unwrap_err();
        assert!(!err.to_string().is_empty());
    });
}

#[test]
fn admin_alter_shared_layer_rejects_executor_bound() {
    // 共享分发层（仅 storage 句柄）必须显式拒绝，不得静默假成功
    let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    for a in [
        actions::ALTER_ADD_COLUMN,
        actions::ALTER_RENAME_COLUMN,
        actions::ALTER_RENAME_TABLE,
    ] {
        let err = dispatch_admin_action(&storage, a, &json!({}), None).unwrap_err();
        assert!(err.to_string().contains("executor-bound"), "{a}: {err}");
    }
}
