//! v1.6 收尾验证：token 生命周期审计落表 + internal call 整链预检
//!
//! 补齐两处"实现完成、验证不全"（上帝视角三轮审计口径）：
//! 1. token 审计入链有真实落表断言（audit 表出现 intent_gate:token_issued）
//! 2. 整链预检（ADR-039）专测：外层 saga 缺 why 含危险步骤 → 整链拒；
//!    外层带匹配 why → 整链执行（内层不重发 token）

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::protocol::request::RequestMeta;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use pks_db::storage::saga::SagaStep;
use serde_json::json;
use std::collections::HashMap;

fn exec_admin<R>(db: &PksDb, f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("finalizer")), None, f)
}

fn wait_audit_flush() {
    std::thread::sleep(std::time::Duration::from_millis(900));
}

/// 建库 + enforce 表（带 data_migration 标签）。
fn setup() -> PksDb {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    exec_admin(&db, || {
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "guard_t",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "v", "field_type": "string"},
                ],
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");
        let set_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("set_intent_policy".into()),
            data: json!({
                "table": "guard_t",
                "policy": {
                    "intent_labels": ["data_migration"],
                    "governance_mode": "enforce",
                    "label_cap": 5,
                }
            }),
            ..Default::default()
        };
        let resp = db.execute(&set_req).expect("set_intent_policy 应成功");
        assert_eq!(resp.status, "success");
    });
    db
}

/// 毁灭性请求（空 filters Delete）构造。
fn destructive_delete(table: &str, why: Option<&str>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table.into(),
        filters: HashMap::new(),
        meta: why.map(|w| RequestMeta {
            why: Some(w.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

// ── 收尾 1：token 生命周期审计落表 ──────────────────────────────────

#[test]
fn token_issued_lifecycle_event_lands_in_audit_table() {
    let db = setup();

    // 首发毁灭性 delete（带 why）→ 闸门走 L2 发 token → token_issued 审计事件
    let resp = exec_admin(&db, || {
        db.execute(&destructive_delete("guard_t", Some("data_migration")))
            .expect("首发应返回 pending_confirmation")
    });
    assert_eq!(resp.status, "pending_confirmation", "L2 挑战应发出");
    let token = resp.confirm_token.expect("token 应存在");

    // 确认重放 → token consumed 审计事件
    let confirm_req = DsqpRequest {
        meta: Some(RequestMeta {
            why: Some("data_migration".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..destructive_delete("guard_t", None)
    };
    let resp = exec_admin(&db, || db.execute(&confirm_req).expect("确认重放应成功"));
    assert_eq!(resp.status, "success", "确认后应执行");

    // 审计表断言：token_issued 与 consumed 事件都真实落表
    wait_audit_flush();
    let entries = db.query_audit_log(500, None);
    let ops: Vec<&str> = entries.iter().map(|e| e.operation.as_str()).collect();
    assert!(
        ops.contains(&"intent_gate:token_issued"),
        "审计表应含 intent_gate:token_issued，实际: {ops:?}"
    );
    assert!(
        ops.contains(&"intent_gate:token_consumed"),
        "审计表应含 intent_gate:token_consumed，实际: {ops:?}"
    );
    // extend 带主体（ADR-039 口径）。V3 编码往返使 Json 列落为字符串形态——
    // 解析后应为含 subject/detail 的对象。
    let issued = entries
        .iter()
        .find(|e| e.operation == "intent_gate:token_issued")
        .expect("token_issued 条目");
    let ext = issued
        .extend
        .as_ref()
        .and_then(|e| match e {
            serde_json::Value::Object(_) => Some(e.clone()),
            serde_json::Value::String(s) => serde_json::from_str(s).ok(),
            _ => None,
        })
        .expect("token_issued extend 应可解析");
    assert!(
        ext.get("subject").is_some() && ext.get("detail").is_some(),
        "token_issued extend 应含 subject/detail: {ext:?}"
    );
}

// ── 收尾 2：整链预检（ADR-039）──────────────────────────────────────

/// saga 步骤集：Insert（enforce 表）+ 空 filters Delete（毁灭性）。
fn dangerous_saga(why: Option<&str>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "guard_t".into(),
        steps: vec![
            SagaStep {
                name: "insert_row".into(),
                operation: "insert".into(),
                table: "guard_t".into(),
                data: HashMap::from([("id".into(), json!(1)), ("v".into(), json!("x"))]),
                filters: HashMap::new(),
                vector: None,
                query_text: None,
            },
            SagaStep {
                name: "purge_all".into(),
                operation: "delete".into(),
                table: "guard_t".into(),
                data: HashMap::new(),
                filters: HashMap::new(), // 空 filters = 毁灭性步骤
                vector: None,
                query_text: None,
            },
        ],
        meta: why.map(|w| RequestMeta {
            why: Some(w.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn saga_preflight_rejects_dangerous_chain_without_why() {
    let db = setup();

    // 外层 saga 缺 why + 含毁灭步骤 + enforce 表 → 整链拒绝（步骤零执行）
    let resp = exec_admin(&db, || {
        db.execute(&dangerous_saga(None)).expect("应返回响应")
    });
    assert_eq!(resp.status, "error", "缺 why 的危险链应整链拒: {:?}", resp.error);
    let code = resp.error_code.map(|c| c.as_str().to_string());
    assert_eq!(
        code.as_deref(),
        Some("META_WHY_REQUIRED"),
        "错误码: {code:?} / msg: {:?}",
        resp.error
    );

    // 零执行验证：表内无 saga 步骤副作用（insert 未发生——scan 不到业务行）
    let rows = db.storage().scan("guard_t").expect("scan 应成功");
    assert!(
        rows.iter().all(|r| r.values.iter().all(|v| v.is_null()))
            || rows.is_empty(),
        "整链拒绝时步骤零执行（rows={}）",
        rows.len()
    );
}

#[test]
fn saga_preflight_passes_with_matching_why() {
    let db = setup();

    // 外层 saga 带匹配 why → 整链放行执行（外层单确认覆盖语义）
    let resp = exec_admin(&db, || {
        db.execute(&dangerous_saga(Some("data_migration")))
            .expect("带 why 的 saga 应执行")
    });
    // saga 本身成功（步骤结果在 data 内，无论步骤成败——预检不再拦）
    assert_ne!(resp.status, "error", "匹配 why 整链应放行: {:?}", resp.error);
    // 预检未发 token：响应不是 pending_confirmation
    assert_ne!(
        resp.status, "pending_confirmation",
        "外层 saga 非闸门操作，预检只做静态判定不发 token"
    );
}

// ── 收尾 3：verify 档生产接线（工单仓 e2e）──────────────────────────

#[test]
fn verify_mode_ticket_lifecycle() {
    use pks_db::protocol::request::RequestMeta;
    let db = setup();

    // 1. 建 verify 档策略表（approval_required + approval_mode=verify）
    exec_admin(&db, || {
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "verify_t",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                ],
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");
        let set_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("set_intent_policy".into()),
            data: json!({
                "table": "verify_t",
                "policy": {
                    "intent_labels": ["data_migration"],
                    "governance_mode": "enforce",
                    "approval_required": true,
                    "approval_mode": "verify",
                    "label_cap": 5,
                }
            }),
            ..Default::default()
        };
        let resp = db.execute(&set_req).expect("set_intent_policy 应成功");
        assert_eq!(resp.status, "success");

        // 2. 注册工单（限定 alice 主体 + 意图 + 行数上限）
        let ticket_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("set_approval_ticket".into()),
            data: json!({
                "ticket_id": "AP-1",
                "token": "tok-secret",
                "allowed_why": "data_migration",
                "max_rows": 100,
                "subject": "verify-alice",
            }),
            ..Default::default()
        };
        let resp = db.execute(&ticket_req).expect("set_approval_ticket 应成功");
        assert_eq!(resp.status, "success");
    });

    // 3. verify 档毁灭性操作：缺审批凭据 → APPROVAL_REQUIRED
    let resp = exec_admin(&db, || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "verify_t".into(),
            filters: HashMap::new(),
            meta: Some(RequestMeta {
                why: Some("data_migration".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("应返回响应")
    });
    assert_eq!(
        resp.error_code.map(|c| c.as_str().to_string()).as_deref(),
        Some("APPROVAL_REQUIRED"),
        "verify 档缺凭据应 APPROVAL_REQUIRED: {:?}",
        resp.error
    );

    // 4. 带合法凭据（alice 主体）→ 通过（pending 挑战进入 L2）
    let resp = scope_with_auth_sync(
        Some(Principal {
            id: "verify-alice".into(),
            kind: pks_db::auth::PrincipalKind::User,
            tenant_id: None,
            roles: vec![],
            enabled: true,
        }),
        None,
        || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "verify_t".into(),
                filters: HashMap::new(),
                meta: Some(RequestMeta {
                    why: Some("data_migration".into()),
                    approval: Some(json!({"ticket_id": "AP-1", "token": "tok-secret"})),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("应返回响应")
        },
    );
    assert_eq!(
        resp.status, "pending_confirmation",
        "verify 档凭据通过后进入 L2 挑战: {:?}",
        resp.error
    );

    // 5. 工单已消费（take 语义）：同凭据重放 → APPROVAL_REQUIRED
    let resp = exec_admin(&db, || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "verify_t".into(),
            filters: HashMap::new(),
            meta: Some(RequestMeta {
                why: Some("data_migration".into()),
                approval: Some(json!({"ticket_id": "AP-1", "token": "tok-secret"})),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("应返回响应")
    });
    assert_eq!(
        resp.error_code.map(|c| c.as_str().to_string()).as_deref(),
        Some("APPROVAL_REQUIRED"),
        "工单一次性消费：重放应拒（not found or already consumed）: {:?}",
        resp.error
    );
}
