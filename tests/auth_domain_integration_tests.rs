//! auth 域跨 crate 集成测试（Plan34 S4-1 回根）。
//!
//! 这 5 个测试原居 src/auth/{user_registry,identity_group,column_security}.rs
//! 的 cfg(test) 块，因引用 engine（PksDb::open_memory）/executor（DsqpExecutor）
//! /根包 storage（BitcaskBackend）随域迁 pks-auth 时摘除回根——pks-auth 只依赖
//! pks-common/pks-crypto，不得反向依赖根包装配面。测试逻辑与 HEAD 版逐字一致，
//! 仅调用路径经 pks_db::auth:: re-export shim 解析（行为等价）。

use pks_db::auth::principal_context;
use pks_db::auth::user_registry::{
    self, UserEntry, UserRegistry, bump_epoch, create_api_key_credential,
    create_password_credential, current_epoch, delete_credential_row, delete_role_row,
    delete_user_rows, ensure_user_tables, load_custom_roles_into, write_role_row, write_user_row,
};
use pks_db::auth::identity_group::{
    IdentityGroupRegistry, link_identity, unlink_identity,
};
use pks_db::auth::{ColumnSecurity, ColumnSecurityPolicy, Principal, PrincipalKind};

// ── helpers（随测试自原文件迁出）──────────────────────────────────────

fn entry(uid: &str, roles: &[&str], enabled: bool) -> UserEntry {
    UserEntry {
        user_id: uid.into(),
        kind: "user".into(),
        roles: roles.iter().map(|s| s.to_string()).collect(),
        enabled,
        tenant_id: String::new(),
        created_at: 100,
    }
}

fn user(id: &str, tenant: Option<&str>) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::Agent,
        tenant_id: tenant.map(Into::into),
        roles: vec![],
        enabled: true,
    }
}

fn make_principal(roles: &[&str]) -> Principal {
    Principal {
        id: "test".into(),
        kind: PrincipalKind::User,
        tenant_id: None,
        roles: roles.iter().map(|s| s.to_string()).collect(),
        enabled: true,
    }
}

/// 测试专用放行 Authorizer。
///
/// 背景：🔴-18.99（2026-08-11, 614c28b0）起 dispatch_guard 无 Authorizer 时
/// 对 DML fail-closed——本模块测试的 Insert 前置数据写入需要显式授权。
/// 列安全测试只测 Select 列裁剪，授权语义与测试目标正交，全放行即可。
struct TestAllowAllAuthorizer;

impl pks_db::auth::Authorizer for TestAllowAllAuthorizer {
    fn authorize(
        &self,
        _principal: &Principal,
        _ctx: &pks_db::auth::AuthorizationContext,
    ) -> Result<pks_db::auth::AuthzDecision, pks_db::error::PksError> {
        Ok(pks_db::auth::AuthzDecision::Allow)
    }
}

// ── user_registry：PksDb 系统表全链路 ────────────────────────────────

/// 集成：open_memory → ensure 表 → 直写行 → 重载 → 认证往返 → 禁用即时生效。
#[test]
fn storage_roundtrip_and_epoch_reload() {
    let db = pks_db::engine::PksDb::open_memory().expect("open_memory");
    ensure_user_tables(db.storage().as_ref(), &db.entity_graph()).expect("ensure");

    // 直写用户 + api_key 凭证（单节点写原语路径）
    write_user_row(db.storage().as_ref(), &entry("alice", &["read_write"], true))
        .expect("write user");
    let (cred_id, plaintext) =
        create_api_key_credential(db.storage().as_ref(), "alice", 0).expect("create key");
    let phc_cred =
        create_password_credential(db.storage().as_ref(), "alice", "pw-secret", 0).expect("pwd");

    // 新注册表（挂同一 storage）→ 重载恢复
    let reg = UserRegistry::new_detached();
    reg.attach_storage(db.storage());
    let n = reg.reload_from_storage().expect("reload");
    assert_eq!(n, 1, "one user loaded");

    let p = reg.verify_api_key(&plaintext).expect("key verifies");
    assert_eq!(p.id, "alice");
    assert_eq!(p.roles, vec!["read_write".to_string()]);
    let p2 = reg.verify_password("alice", "pw-secret").expect("pwd verifies");
    assert_eq!(p2.id, "alice");
    assert!(reg.verify_password("alice", "nope").is_none());

    // write_user_row 已 bump epoch → 无需手动 reload，读路径自动收敛
    write_user_row(db.storage().as_ref(), &entry("alice", &["read_only"], true))
        .expect("demote");
    let p3 = reg.verify_api_key(&plaintext).expect("still verifies");
    assert_eq!(p3.roles, vec!["read_only".to_string()], "epoch 懒重载生效");

    // 删凭证 → key 立即失效
    delete_credential_row(db.storage().as_ref(), &cred_id).expect("del cred");
    assert!(reg.verify_api_key(&plaintext).is_none(), "revoked key dead");

    // 删用户 → 密码也失效
    delete_user_rows(db.storage().as_ref(), "alice").expect("del user");
    assert!(reg.verify_password("alice", "pw-secret").is_none());
    assert!(reg.find_credential(&phc_cred).is_none(), "cascade credential delete");

    // epoch 只增不减
    let e1 = current_epoch();
    bump_epoch();
    assert!(current_epoch() > e1);
}

/// 自定义角色持久化往返：写行 → 全新 RoleRegistry 回灌。
#[test]
fn custom_role_persist_and_reload() {
    let db = pks_db::engine::PksDb::open_memory().expect("open_memory");
    ensure_user_tables(db.storage().as_ref(), &db.entity_graph()).expect("ensure");
    let role = pks_db::auth::rbac::Role {
        name: "analytics_ro".into(),
        permissions: vec![pks_db::auth::rbac::Permission {
            privilege: pks_db::auth::rbac::Privilege::Select,
            resource: pks_db::auth::rbac::Resource::Table("events".into()),
            grantable: true,
        }],
        is_builtin: false,
    };
    write_role_row(db.storage().as_ref(), &role).expect("write role");
    let reg2 = pks_db::auth::rbac::RoleRegistry::default();
    let n = load_custom_roles_into(&reg2, db.storage().as_ref()).expect("reload");
    assert_eq!(n, 1);
    let got = reg2.get("analytics_ro").expect("role restored");
    assert_eq!(got.permissions.len(), 1);

    // builtin 拒绝持久化
    let builtin = pks_db::auth::rbac::Role::builtin_roles().remove(0);
    assert!(write_role_row(db.storage().as_ref(), &builtin).is_err());
    assert!(delete_role_row(db.storage().as_ref(), "super_admin").is_err());
}

// ── identity_group：__pks_identity_links 系统表全链路 ────────────────

/// 系统表全链路：超管 link（建表+写行+内存）→ 拒绝非超管 → 新注册表
/// 从 storage 重载恢复同一映射（启动加载语义）→ unlink 清持久层。
#[test]
fn link_persist_and_reload_roundtrip() {
    let db = pks_db::engine::PksDb::open_memory().expect("open_memory");
    let reg = IdentityGroupRegistry::new();

    // 非超管（普通 Agent 身份）link → PermissionDenied（不能自证归属）。
    let denied =
        principal_context::scope_with_auth_sync(Some(user("agent-1", None)), None, || {
            link_identity(
                db.storage().as_ref(),
                &db.entity_graph(),
                &reg,
                "agent-1",
                "xiaowang",
            )
        });
    assert!(
        matches!(denied, Err(pks_db::error::PksError::PermissionDenied(_))),
        "非超管 link 应拒绝（实际 {denied:?}）"
    );

    // 超管 link → 成功（含首次自动建表）。
    principal_context::scope_with_auth_sync(Some(Principal::super_admin("root")), None, || {
        link_identity(
            db.storage().as_ref(),
            &db.entity_graph(),
            &reg,
            "agent-1",
            "xiaowang",
        )
    })
    .expect("超管 link 应成功");
    assert_eq!(reg.linked_user("agent-1").as_deref(), Some("xiaowang"));

    // 新注册表从 storage 权威重载 → 同一映射恢复（启动加载语义）。
    let reg2 = IdentityGroupRegistry::new();
    let n = reg2
        .load_from_storage(db.storage().as_ref())
        .expect("load 应成功");
    assert_eq!(n, 1, "应重载 1 条映射（实际 {n}）");
    assert_eq!(reg2.linked_user("agent-1").as_deref(), Some("xiaowang"));

    // 超管 unlink → 内存 + 持久层都清（再重载为 0）。
    principal_context::scope_with_auth_sync(Some(Principal::super_admin("root")), None, || {
        unlink_identity(db.storage().as_ref(), &reg2, "agent-1")
    })
    .expect("超管 unlink 应成功");
    let reg3 = IdentityGroupRegistry::new();
    let n = reg3
        .load_from_storage(db.storage().as_ref())
        .expect("load 应成功");
    assert_eq!(n, 0, "unlink 后重载应为 0（实际 {n}）");
}

// ── column_security：DsqpExecutor + principal_context scope ─────────

/// 集成测试：DsqpExecutor + with_column_security + principal_context scope。
///
/// 验证完整链路：注册列安全策略 → execute_select 在 principal scope 内
/// 自动移除不可见列。
#[tokio::test]
async fn executor_select_filters_columns_by_role() {
    use pks_db::executor::DsqpExecutor;
    use pks_db::protocol::{DsqpOperation, DsqpRequest};
    use pks_db::storage::pks_backend::StorageBackend;
    use std::sync::Arc;

    // 构造内存存储 + executor
    let storage = Arc::new(pks_db::storage::BitcaskBackend::open_memory().unwrap());

    // 列安全策略：employees.salary 仅 hr 可见
    let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
    let executor = DsqpExecutor::new(storage.clone())
        .with_column_security(ColumnSecurity::new(policy))
        .with_authorizer(std::sync::Arc::new(TestAllowAllAuthorizer));

    // 注册实体 + 建表
    use pks_db::entity::EntityDef;
    use pks_db::entity::field::{FieldDef, FieldType};
    let entity = EntityDef {
        table_name: "employees".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    executor
        .entity_graph
        .insert("employees".into(), entity.clone());
    storage.create_table(&entity).unwrap();

    // 插入一行
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "employees".into(),
        data: serde_json::json!({"id": 1, "salary": 50000}),
        ..Default::default()
    };
    executor.execute(&insert_req).unwrap();

    // 以 user 角色查询 → salary 应被移除
    let user_principal = make_principal(&["user"]);
    let resp = pks_db::auth::principal_context::scope(Some(user_principal), async {
        let select_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "employees".into(),
            ..Default::default()
        };
        executor.execute_select(&select_req).unwrap()
    })
    .await;

    assert_eq!(resp.data.len(), 1);
    assert!(
        !resp.data[0].contains_key("salary"),
        "user 角色不应看到 salary 列"
    );
    assert!(resp.data[0].contains_key("id"), "id 列应可见");
}

/// 集成测试：hr 角色查询 → salary 列应保留。
#[tokio::test]
async fn executor_select_keeps_columns_for_matching_role() {
    use pks_db::executor::DsqpExecutor;
    use pks_db::protocol::{DsqpOperation, DsqpRequest};
    use pks_db::storage::pks_backend::StorageBackend;
    use std::sync::Arc;

    let storage = Arc::new(pks_db::storage::BitcaskBackend::open_memory().unwrap());

    let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
    let executor = DsqpExecutor::new(storage.clone())
        .with_column_security(ColumnSecurity::new(policy))
        .with_authorizer(std::sync::Arc::new(TestAllowAllAuthorizer));

    use pks_db::entity::EntityDef;
    use pks_db::entity::field::{FieldDef, FieldType};
    let entity = EntityDef {
        table_name: "employees".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    executor
        .entity_graph
        .insert("employees".into(), entity.clone());
    storage.create_table(&entity).unwrap();

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "employees".into(),
        data: serde_json::json!({"id": 1, "salary": 50000}),
        ..Default::default()
    };
    executor.execute(&insert_req).unwrap();

    // hr 角色查询 → salary 应保留
    let hr_principal = make_principal(&["hr"]);
    let resp = pks_db::auth::principal_context::scope(Some(hr_principal), async {
        let select_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "employees".into(),
            ..Default::default()
        };
        executor.execute_select(&select_req).unwrap()
    })
    .await;

    assert_eq!(resp.data.len(), 1);
    assert!(
        resp.data[0].contains_key("salary"),
        "hr 角色应看到 salary 列"
    );
}
