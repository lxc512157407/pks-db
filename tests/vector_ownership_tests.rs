//! plan24 P1-B 端到端验证：向量检索行级 owner 过滤（VectorSearch）。
//!
//! 验收口径（plan24 §P1 轨 B）：
//! - **行级过滤正确性**：owner 档下，alice 与 mallory 各自插入带 $vector 的行，
//!   VectorSearch 只见自己的行（元数据归属过滤 = ANN pre-filter）。
//! - **伪造走私**：filters 里偷渡 `_pks_owner`（顶层/嵌套）被 strip 后注入，
//!   不能借 filter 放大可见性。
//! - **召回不变**：无归属列场景 / off 档 / 超管 → 搜索行为与 P1-B 前一致
//!   （off 档零注入，结果集相同）。
//!
//! 依赖：vector-search + ai-native 双 feature 门控（$vector 插入与索引）。

mod common;

use common::TestDbBuilder;
use pks_db::auth::owner_stamp::set_rls_mode;
use pks_db::auth::{Principal, PrincipalKind, RlsMode, principal_context};
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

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

fn exec_as(
    db: &pks_db::engine::PksDb,
    p: Option<Principal>,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<DsqpResponse> {
    principal_context::scope_with_auth_sync(p, None, || db.execute(req))
}

fn vector_doc(id: i64, tag: &str) -> Value {
    json!({
        "id": id,
        "name": tag,
        "$vector": [match id % 3 { 0 => 0.1, 1 => 0.4, _ => 0.7 }, 0.5]
    })
}

fn vector_search(table: &str, top_k: usize) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: table.into(),
        vector: Some(vec![0.5, 0.5]),
        top_k: Some(top_k),
        ..Default::default()
    }
}

/// 主验收：行级过滤正确性——各自只见自己的向量行；top_k 拉满也不越界。
#[test]
fn vector_search_respects_row_level_ownership() {
    if !cfg!(feature = "vector-search") {
        return; // 非 vector 构建下此文件编译为空壳
    }
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    // alice 插 2 行、mallory 插 2 行（均带 $vector → index_vector_if_present
    // 把盖章后的 _pks_owner 注入向量元数据）。
    for (who, ids) in [("alice", [1_i64, 2_i64]), ("mallory", [3_i64, 4_i64])] {
        for id in ids {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table.clone(),
                data: vector_doc(id, &format!("doc-{id}")),
                ..Default::default()
            };
            exec_as(db, Some(user(who)), &req).expect("insert ok");
        }
    }

    // alice 检索 top_k=10（超过总量 4）：候选含全部行，但只回自己的 2 行。
    let resp = exec_as(db, Some(user("alice")), &vector_search(&table, 10))
        
        .expect("search ok");
    assert_eq!(resp.total, Some(2), "alice 应只命中自己的 2 行");
    assert!(
        resp.data.iter().all(|r| !matches!(
            r.get("name").and_then(|v| v.as_str()),
            Some("doc-3") | Some("doc-4")
        )),
        "mallory 的行不得出现在 alice 结果中"
    );

    // mallory 对称验证。
    let resp = exec_as(db, Some(user("mallory")), &vector_search(&table, 10))
        
        .expect("search ok");
    assert_eq!(resp.total, Some(2), "mallory 应只命中自己的 2 行");
}

/// 走私防线：客户端在 filters 里塞 `_pks_owner`（他人值）→ strip-then-inject
/// 覆盖为自己的组，不能借此读他人行。
#[test]
fn vector_filter_owner_smuggling_stripped() {
    if !cfg!(feature = "vector-search") {
        return;
    }
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    for (who, id) in [("alice", 1_i64), ("mallory", 2)] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.clone(),
            data: vector_doc(id, &format!("doc-{id}")),
            ..Default::default()
        };
        exec_as(db, Some(user(who)), &req).expect("insert ok");
    }

    // mallory 谎称自己是 alice（filter 归属走私）→ 应被剥离重注，仍只见自己。
    let mut smuggle = vector_search(&table, 10);
    smuggle.filters.insert(
        "_pks_owner".into(),
        json!("t1:alice"),
    );
    let resp = exec_as(db, Some(user("mallory")), &smuggle)
        
        .expect("search ok");
    assert_eq!(
        resp.total,
        Some(1),
        "走私 filters 不改变可见性：mallory 仍只见自己的 1 行"
    );
}

/// 召回不变锚①：超管豁免注入 → 全量候选可回（与 off 档同语义）。
#[test]
fn super_admin_sees_all_rows_no_recall_loss() {
    if !cfg!(feature = "vector-search") {
        return;
    }
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    for (who, id) in [("alice", 1_i64), ("mallory", 2)] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.clone(),
            data: vector_doc(id, &format!("doc-{id}")),
            ..Default::default()
        };
        exec_as(db, Some(user(who)), &req).expect("insert ok");
    }

    let admin = Principal::super_admin("root");
    let resp = exec_as(db, Some(admin), &vector_search(&table, 10))
        
        .expect("search ok");
    assert_eq!(resp.total, Some(2), "超管豁免：全量可见（召回无损）");
}

/// 召回不变锚②：off 档（默认部署形态）普通用户也全量可见——P1-B 未引入
/// 默认行为变化。
#[test]
fn off_mode_keeps_legacy_full_visibility() {
    if !cfg!(feature = "vector-search") {
        return;
    }
    let handle = TestDbBuilder::new().with_users_table().build();
    // 显式置 off（默认即 off，防前序测试泄漏由 ModeGuard 兜底）
    set_rls_mode(RlsMode::Off);
    let table = handle.first_table().to_string();
    let db = &handle.db;

    for (who, id) in [("alice", 1_i64), ("mallory", 2)] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.clone(),
            data: vector_doc(id, &format!("doc-{id}")),
            ..Default::default()
        };
        exec_as(db, Some(user(who)), &req).expect("insert ok");
    }

    let resp = exec_as(db, Some(user("alice")), &vector_search(&table, 10))
        
        .expect("search ok");
    assert_eq!(resp.total, Some(2), "off 档回归锚：全量可见");
}

/// 严格档 fail-closed：受保护表 + 无 principal → VectorSearch 拒绝而非泄全量。
#[test]
fn strict_mode_unauthenticated_vector_search_denied() {
    if !cfg!(feature = "vector-search") {
        return;
    }
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = strict_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    let result = exec_as(db, None, &vector_search(&table, 10));
    assert!(result.is_err(), "strict 档匿名向量检索必须 fail-closed");
}

fn strict_mode() -> ModeGuard {
    set_rls_mode(RlsMode::Strict);
    ModeGuard
}

// HashMap import 保持（filters 克隆依赖显式类型可见性）
#[allow(unused)]
fn _type_anchor(_m: HashMap<String, Value>) {}
