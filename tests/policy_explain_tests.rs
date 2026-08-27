//! plan38 S1 端到端验证：policy EXPLAIN——`explain=true` 回放安全管道决策树。
//!
//! 验收（plan38 §2.A）：
//! - owner 档下 explain 输出 `security.ownership`：注入谓词（`$in` 身份组）、
//!   身份组、principal 快照；
//! - 客户端 filters 走私 `_pks_owner` → `stripped_client_refs` 有记录；
//! - off 档 explain → `ownership.applied=false`（无注入）；
//! - explain 不改变真实执行语义（同请求不带 explain 的结果与既往一致）。

mod common;

use common::TestDbBuilder;
use pks_db::auth::owner_stamp::set_rls_mode;
use pks_db::auth::{Principal, PrincipalKind, RlsMode, principal_context};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::Value;

struct ModeGuard;
impl Drop for ModeGuard {
    fn drop(&mut self) {
        set_rls_mode(RlsMode::Off);
    }
}

fn owner_mode() -> ModeGuard {
    set_rls_mode(RlsMode::Owner);
    ModeGuard
}

fn user(id: &str) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::User,
        tenant_id: Some("t1".into()),
        roles: vec![pks_db::auth::rbac::BUILTIN_READ_WRITE.to_string()],
        enabled: true,
    }
}

fn explain_select(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.into(),
        explain: Some(true),
        ..Default::default()
    }
}

/// 从 explain 响应取 security 节点。
fn security_node(resp: &pks_db::protocol::DsqpResponse) -> Value {
    resp.explain
        .as_ref()
        .and_then(|p| p.get("security"))
        .cloned()
        .expect("explain 应含 security 节点")
}

#[test]
fn owner_mode_explain_shows_injected_predicate_and_group() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();

    let resp = principal_context::scope_with_auth_sync(
        Some(user("alice")),
        None,
        || handle.db.execute(&explain_select(&table)),
    )
    .expect("explain ok");

    let sec = security_node(&resp);
    // ownership：applied=true + 注入 $in 组（单元素 = 自己）
    let own = sec.get("ownership").expect("ownership 节点");
    assert_eq!(own.get("applied"), Some(&serde_json::json!(true)));
    let group = own
        .get("injected_group")
        .and_then(|g| g.as_array())
        .expect("injected_group 数组");
    assert!(
        group.iter().any(|v| v == &serde_json::json!("t1:alice")),
        "身份组应含 t1:alice，实际 {group:?}"
    );
    // verdict = allowed（有 principal + 有归属列）
    assert_eq!(sec.get("verdict"), Some(&serde_json::json!("allowed")));
    // principal 快照
    assert_eq!(
        sec.pointer("/principal/id"),
        Some(&serde_json::json!("alice"))
    );
}

#[test]
fn smuggled_owner_ref_appears_in_stripped_list() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();

    let mut req = explain_select(&table);
    req.filters
        .insert("_pks_owner".into(), serde_json::json!("t1:victim"));

    let resp = principal_context::scope_with_auth_sync(Some(user("mallory")), None, || {
        handle.db.execute(&req)
    })
    .expect("explain ok");

    let own = security_node(&resp)
        .get("ownership")
        .cloned()
        .expect("ownership");
    let stripped = own
        .get("stripped_client_refs")
        .and_then(|s| s.as_array())
        .expect("stripped_client_refs");
    assert!(
        stripped.contains(&serde_json::json!("_pks_owner")),
        "走私引用应被记录，实际 {stripped:?}"
    );
}

#[test]
fn off_mode_explain_shows_no_injection() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // off（默认档）——ModeGuard 兜底复位
    set_rls_mode(RlsMode::Off);
    let _g = ModeGuard;
    let table = handle.first_table().to_string();

    let resp = principal_context::scope_with_auth_sync(Some(user("alice")), None, || {
        handle.db.execute(&explain_select(&table))
    })
    .expect("explain ok");

    let own = security_node(&resp)
        .get("ownership")
        .cloned()
        .expect("ownership");
    assert_eq!(own.get("applied"), Some(&serde_json::json!(false)));
    assert_eq!(
        own.get("injected_group").and_then(|g| g.as_array().map(|a| a.len())),
        Some(0),
        "off 档不注入"
    );
}

/// explain 只读不执行：同表先 insert 一行，explain 后数据行数不变。
#[test]
fn explain_does_not_execute_side_effects() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.clone(),
        data: serde_json::json!({"id": 1, "name": "x"}),
        ..Default::default()
    };
    principal_context::scope_with_auth_sync(Some(Principal::super_admin("t")), None, || {
        db.execute(&insert_req).expect("insert")
    });

    let before = principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("t")),
        None,
        || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: table.clone(),
                ..Default::default()
            })
        },
    )
    .expect("select")
    .total;

    let _explain = principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("t")),
        None,
        || db.execute(&explain_select(&table)),
    )
    .expect("explain ok");

    let after = principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("t")),
        None,
        || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table,
                ..Default::default()
            })
        },
    )
    .expect("select");
    assert_eq!(before, after.total, "explain 不改变数据");
}
