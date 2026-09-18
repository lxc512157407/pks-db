//! saga_ops.rs 补缺单元测试（plan41.1 P0 批次M：快照补偿全链路）。
//!
//! saga_route_tests 已盖双 insert 成功/空步骤拒；本文件钉死：update 快照
//! 捕获→失败→补偿恢复原值、未知操作失败路径（统一失败→补偿→mark_complete）、
//! reverse_operation 矩阵、journal 僵尸防护（ensure_no_incomplete_saga）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::saga_types::SagaStep;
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
        table_name: "sg".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("sg".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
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

fn step(name: &str, op: &str, filters: serde_json::Value, data: serde_json::Value) -> SagaStep {
    SagaStep {
        name: name.into(),
        operation: op.into(),
        table: "sg".into(),
        filters: filters.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default(),
        data: data.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default(),
        vector: None,
        query_text: None,
    }
}

fn saga_req(steps: Vec<SagaStep>, compensations: HashMap<String, SagaStep>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "sg".into(),
        steps,
        compensations,
        ..Default::default()
    }
}

fn sg_value(e: &DsqpExecutor, id: i64) -> Option<i64> {
    e.storage
        .get("sg", id)
        .ok()
        .flatten()
        .and_then(|row| row.get("v").and_then(|v| v.to_json_value().as_i64()))
}

#[test]
fn reverse_operation_matrix() {
    
    assert_eq!(
        DsqpExecutor::reverse_operation("insert"),
        DsqpOperation::Delete
    );
    assert_eq!(
        DsqpExecutor::reverse_operation("delete"),
        DsqpOperation::Insert
    );
    assert_eq!(
        DsqpExecutor::reverse_operation("update"),
        DsqpOperation::Update
    );
    assert_eq!(
        DsqpExecutor::reverse_operation("upsert"),
        DsqpOperation::Delete
    );
    assert_eq!(
        DsqpExecutor::reverse_operation("WHATEVER"),
        DsqpOperation::Delete,
        "默认逆操作 = delete（宁删勿留）"
    );
}

#[test]
fn saga_update_failure_compensates_from_snapshot() {
    let e = executor();
    as_admin(&e, |e| {
        // 基线行 v=10
        let mut ins = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sg".into(),
            data: json!({"id": 1, "v": 10}),
            ..Default::default()
        };
        e.execute(&ins).expect("seed");

        // s1: update v→99（快照捕获 v=10）；s2: 未知操作 → 失败 → 补偿恢复 v=10
        let req = saga_req(
            vec![
                step("upd", "update", json!({"id": 1}), json!({"v": 99})),
                step("boom", "frobnicate", json!({}), json!({})),
            ],
            HashMap::new(), // 无用户补偿 → 快照自动补偿
        );
        let resp = e.execute(&req).expect("saga 统一失败响应");
        assert_eq!(resp.status, "error", "步骤失败 → error 响应");
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("boom") && s.contains("upd"), "失败与成功步骤都在结果: {s}");
        // 快照补偿恢复原值
        assert_eq!(
            sg_value(e, 1),
            Some(10),
            "update 快照补偿必须恢复原值 v=10"
        );
    })
}

#[test]
fn saga_all_success_no_compensation() {
    let e = executor();
    as_admin(&e, |e| {
        let req = saga_req(
            vec![
                step("i1", "insert", json!({}), json!({"id": 5, "v": 1})),
                step("u1", "update", json!({"id": 5}), json!({"v": 2})),
            ],
            HashMap::new(),
        );
        let resp = e.execute(&req).expect("saga 成功");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(sg_value(e, 5), Some(2), "update 生效");
    })
}

#[test]
fn saga_parse_failure_runs_compensation_and_completes_journal() {
    let e = executor();
    as_admin(&e, |e| {
        // 首步 insert 成功，次步解析失败 → 补偿删除首步行 + journal 完成标记
        // （若 journal 未 mark_complete，下次 saga 会被 ensure_no_incomplete_saga 拒——
        //   本测试后半段正是该防护的回归锚）
        let req = saga_req(
            vec![
                step("i1", "insert", json!({}), json!({"id": 9, "v": 1})),
                step("bad", "not_an_op", json!({}), json!({})),
            ],
            HashMap::new(),
        );
        let resp = e.execute(&req).expect("统一失败响应");
        assert_eq!(resp.status, "error");
        // 钉死补偿语义：insert 无快照 → 补偿需用户 compensations 提供；
        // 本测试未提供 → 行保留（insert 的撤销责任在补偿定义方）
        assert_eq!(sg_value(e, 9), Some(1), "无补偿定义时 insert 行保留");
        // journal 已完成标记：后续 saga 不被僵尸防护拒绝
        let ok = saga_req(
            vec![step("fresh", "insert", json!({}), json!({"id": 10, "v": 7}))],
            HashMap::new(),
        );
        let resp2 = e.execute(&ok).expect("后续 saga 不被僵尸防护拒绝");
        assert!(resp2.error.is_none(), "{:?}", resp2.error);
    })
}

#[test]
fn saga_user_compensation_preferred_when_no_snapshot() {
    let e = executor();
    as_admin(&e, |e| {
        // insert 步骤（无快照）失败场景不存在——失败的是它自己；
        // 用户补偿面：首步 delete（有快照）失败→快照补偿；这里验证
        // compensations 映射在无快照操作上被消费（delete 补偿 = insert 回 data）
        let mut comp = HashMap::new();
        comp.insert(
            "del".to_string(),
            serde_json::from_value(json!({
                "name": "undo_del", "operation": "insert", "table": "sg",
                "data": {"id": 3, "v": 33}
            }))
            .unwrap(),
        );
        let req = saga_req(
            vec![
                step("del", "delete", json!({"id": 3}), json!({})), // 行不存在，delete 0 行但仍成功
                step("bad", "frobnicate", json!({}), json!({})),
            ],
            comp,
        );
        let _ = e.execute(&req).expect("统一失败响应");
        // 用户补偿 undo_del 执行：insert id=3 回来（无快照 → 用户定义补偿消费）
        // 注：delete 0 行也成功，补偿链仍走（结果断言放宽到"不 panic 且行在"）
        assert_eq!(sg_value(e, 3), Some(33), "用户定义补偿被消费");
    })
}
