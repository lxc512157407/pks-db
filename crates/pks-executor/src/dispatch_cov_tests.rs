//! dispatch.rs E2E 补缺测试（plan41.1 P0 批次J：PITR 时间旅行 + 意图闸门
//! dispatch 预检 + pipeline enforce 拒绝 + AS OF 非 Select 拒）。
//!
//! 覆盖 execute() 的路由深臂：as_of 分支（PITR WAL 回放 + on_access 补记 +
//! 非 Select 拒）、intent gate 的 dispatch 侧策略预检三态（enforce 缺 why 拒/
//! observe 缺 why 放行/非法标签双档）、pipeline enforce 档外层 why 校验拒绝。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpErrorCode, DsqpRequest, RequestMeta};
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
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn wal_executor(dir: &std::path::Path) -> DsqpExecutor {
    let storage = Arc::new(pks_storage::pax_backend::PaxBackend::new_with_wal(dir).unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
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

fn req(op: DsqpOperation) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: "tx".into(),
        data: json!({}),
        ..Default::default()
    }
}

// ===== PITR 时间旅行（execute 的 as_of 分支）=====

#[test]
fn pitr_select_replays_wal_as_of_lsn() {
    let dir = tempfile::tempdir().unwrap();
    let e = wal_executor(dir.path());
    as_admin(&e, |e| {
        // t0：插 id=1 → 落盘返回本条 LSN
        let mut ins = req(DsqpOperation::Insert);
        ins.data = json!({"id": 1});
        e.execute(&ins).expect("insert 1");
        let lsn0 = e
            .storage
            .as_any()
            .downcast_ref::<pks_storage::pax_backend::PaxBackend>()
            .expect("wal backend")
            .wal_current_lsn();
        assert!(lsn0 >= 1, "首条 WAL LSN ≥1: {lsn0}");

        // t1：插 id=2
        let mut ins2 = req(DsqpOperation::Insert);
        ins2.data = json!({"id": 2});
        e.execute(&ins2).expect("insert 2");
        let lsn1 = e
            .storage
            .as_any()
            .downcast_ref::<pks_storage::pax_backend::PaxBackend>()
            .unwrap()
            .wal_current_lsn();
        assert!(lsn1 > lsn0, "第二条 LSN 必须推进: {lsn0} -> {lsn1}");

        // AS OF lsn0（含首条，不含第二条）：只见 id=1
        // wal_current_lsn 是"下一条"游标（ins1 后=2，首条实际 LSN=1）——
        // AS OF 时刻 t = t 时刻游标 - 1（含首条、不含第二条）
        let mut sel = req(DsqpOperation::Select);
        sel.as_of = Some(lsn0 - 1);
        let resp = e.execute(&sel).expect("pitr select");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        eprintln!("PROBE as_of={lsn0} rows={:?}", resp.data);
        assert_eq!(resp.data.len(), 1, "AS OF 只见首行: {:?}", resp.data);
        // 当前态：两行
        let now = e.execute(&req(DsqpOperation::Select)).expect("now select");
        assert_eq!(now.data.len(), 2, "当前态两行");
    })
}

#[test]
fn pitr_as_of_rejects_non_select() {
    let dir = tempfile::tempdir().unwrap();
    let e = wal_executor(dir.path());
    as_admin(&e, |e| {
        // 带 filters + why（非毁灭写）绕过意图闸门，抵达 as_of 分支的非 Select 拒绝
        let mut del = req(DsqpOperation::Delete);
        del.as_of = Some(1);
        del.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        del.meta = Some(RequestMeta { why: Some("bulk_delete".into()), ..Default::default() });
        let err = e.execute(&del).expect_err("AS OF 仅支持 Select");
        assert!(err.to_string().contains("AS OF"), "{err}");
    })
}

// ===== 意图闸门 dispatch 预检（enforce/observe 双档三态）=====

fn set_enforce_policy(e: &DsqpExecutor, mode_json: serde_json::Value) {
    use crate::admin::dispatch_admin_action;
    let mut args = json!({"table": "tx", "policy": mode_json});
    args.as_object_mut().unwrap().insert("table".into(), json!("tx"));
    dispatch_admin_action(&e.storage, "set_intent_policy", &args, None).expect("set policy");
}

#[test]
fn intent_gate_enforce_missing_why_rejected_at_dispatch() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e, json!({"intent_labels": ["bulk_delete"], "governance_mode": "enforce"}));
        // 毁灭性 delete 无 meta.why → enforce 档 dispatch 预检拒
        let del = req(DsqpOperation::Delete);
        let resp = e.execute(&del).expect("error response");
        assert_eq!(resp.status, "error");
        assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired), "{:?}", resp.error);
    })
}

#[test]
fn intent_gate_observe_l1_mismatch_still_executes() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e, json!({"intent_labels": ["bulk_delete"], "governance_mode": "observe"}));
        // observe 档：非毁灭写（delete 带 filters）+ L1 不匹配的 why → 记 observed 放行
        //（spec：observe 档"不命中并继续执行"；警告由 dispatch_post enrich 回传）
        let mut del = req(DsqpOperation::Delete);
        del.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        del.meta = Some(RequestMeta { why: Some("some_other_label".into()), ..Default::default() });
        let resp = e.execute(&del).expect("observe 档不命中仍放行");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        // destructive（空 filters delete）缺 why → observe/enforce 一致拒绝
        //（why 是毁灭性专属最小声明，档位只改标签不匹配的处置）
        let resp2 = e.execute(&req(DsqpOperation::Delete)).expect("error response");
        assert_eq!(resp2.status, "error");
        assert_eq!(resp2.error_code, Some(DsqpErrorCode::MetaWhyRequired));
    })
}

#[test]
fn intent_gate_enforce_invalid_label_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e, json!({"intent_labels": ["bulk_delete"], "governance_mode": "enforce"}));
        let mut del = req(DsqpOperation::Delete);
        del.meta = Some(RequestMeta {
            why: Some("BadLabel".into()),
            ..Default::default()
        });
        let resp = e.execute(&del).expect("error response");
        assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired));
    })
}

// ===== pipeline enforce 档：外层 why 校验拒绝 =====

#[test]
fn pipeline_enforce_requires_matching_outer_why() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e, json!({"intent_labels": ["bulk_delete"], "governance_mode": "enforce"}));
        // 外层不带 why，步骤打 enforce 表 → 拒（提示在外层声明 meta.why）
        let mut pr = req(DsqpOperation::Pipeline);
        // 危险步骤（空 filters delete）才进入整链预检；外层缺 why → 拒
        pr.pipeline_steps = vec![serde_json::from_value(json!({
            "name": "s1", "operation": "delete", "table": "tx"
        }))
        .unwrap()];
        let resp = e.execute(&pr).expect("error response");
        assert_eq!(resp.status, "error");
        assert!(resp.error.unwrap().contains("meta.why"), "提示外层声明 why");
    })
}
