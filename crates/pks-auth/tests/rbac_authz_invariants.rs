//! RBAC 授权决策 fuzz-like 测试（plan41 #17 安全测试增强）
//!
//! 覆盖三个核心入口的确定性测试：
//! 1. `RbacAuthorizer::authorize`——授权决策（deny 优先 + super_admin 短路 + enabled 检查）
//! 2. `RlsConfig`——行级安全配置（tenant 隔离）
//! 3. `ColumnSecurity::filter_row`——列级脱敏（角色门 + 条件脱敏）
//!
//! 不变量（来自产品契约）：
//!   I1: disabled 主体恒 Deny
//!   I2: super_admin 恒 Allow
//!   I3: deny 优先：同主体有 deny 与 allow 命中 ⇒ 必 Deny
//!   I4: 无角色主体恒 Deny（fail-closed）
//!   I5: 决策确定性：同 (principal, ctx) 重复求值一致
//!   I6: RLS 配置正确性
//!   I7: ColumnSecurity 超管可见所有列
//!   I8: ColumnSecurity 无策略列对所有角色可见
//!
//! 运行：`cargo test -p pks-auth --test rbac_authz_invariants -- --test-threads=2`

use pks_auth::rbac::{
    AuthorizationContext, Privilege, Resource, Role, RoleRegistry, RbacAuthorizer, Authorizer,
};
use pks_auth::rls::RlsConfig;
use pks_auth::column_security::{ColumnSecurity, ColumnSecurityPolicy};
use pks_auth::Principal;
use pks_common::principal::BUILTIN_SUPER_ADMIN;
use pks_common::protocol_types::DsqpOperation;
use std::collections::HashMap;
use std::sync::Arc;

fn build_test_registry() -> Arc<RoleRegistry> {
    let registry = RoleRegistry::default();

    // 添加 allow 规则角色
    for i in 0..3 {
        let role = Role {
            name: format!("role_{}", i),
            permissions: vec![
                pks_auth::rbac::Permission {
                    privilege: Privilege::Select,
                    resource: Resource::Table(format!("table_{}", i)),
                    grantable: true,
                },
            ],
            is_builtin: false,
        };
        registry.register(role);
    }

    // 添加 deny 规则角色
    let deny_role = Role {
        name: "role_deny".to_string(),
        permissions: vec![
            pks_auth::rbac::Permission {
                privilege: Privilege::Select,
                resource: Resource::Cluster,
                grantable: false, // deny 规则
            },
        ],
        is_builtin: false,
    };
    registry.register(deny_role);

    Arc::new(registry)
}

fn make_ctx(table: &str) -> AuthorizationContext {
    AuthorizationContext {
        operation: DsqpOperation::Select,
        table: table.into(),
        row_keys: Vec::new(),
        row_owner_values: Vec::new(),
    }
}

#[test]
fn i1_disabled_principal_always_denied() {
    let registry = build_test_registry();
    let authorizer = RbacAuthorizer::new(registry);

    // disabled 主体即使有 super_admin 角色也必须 Deny
    let disabled = Principal {
        id: "disabled_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![BUILTIN_SUPER_ADMIN.to_string()],
        enabled: false,
    };

    let ctx = make_ctx("any_table");
    let result = authorizer.authorize(&disabled, &ctx);
    
    assert!(result.is_ok(), "disabled 主体授权不应 panic");
    let decision = result.unwrap();
    assert!(!decision.is_allow(), "I1: disabled 主体必须 Deny");
}

#[test]
fn i2_super_admin_always_allowed() {
    let registry = build_test_registry();
    let authorizer = RbacAuthorizer::new(registry);

    // super_admin 无需任何角色权限
    let super_admin = Principal::super_admin("admin");
    let ctx = make_ctx("any_table");
    
    let result = authorizer.authorize(&super_admin, &ctx);
    assert!(result.is_ok(), "super_admin 授权不应 panic");
    let decision = result.unwrap();
    assert!(decision.is_allow(), "I2: super_admin 必须 Allow");
}

#[test]
fn i3_deny_takes_precedence() {
    let registry = build_test_registry();
    let authorizer = RbacAuthorizer::new(registry);

    // 构造同时有 allow 和 deny 角色的主体
    let principal = Principal {
        id: "deny_allow_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["role_0".to_string(), "role_deny".to_string()],
        enabled: true,
    };

    let ctx = make_ctx("table_0");
    let result = authorizer.authorize(&principal, &ctx);
    
    assert!(result.is_ok(), "deny+allow 主体授权不应 panic");
    let decision = result.unwrap();
    assert!(!decision.is_allow(), "I3: deny 优先必须 Deny");
}

#[test]
fn i4_no_role_principal_denied() {
    let registry = build_test_registry();
    let authorizer = RbacAuthorizer::new(registry);

    // 无角色主体 = fail-closed
    let principal = Principal {
        id: "no_role_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![],
        enabled: true,
    };

    let ctx = make_ctx("any_table");
    let result = authorizer.authorize(&principal, &ctx);
    
    assert!(result.is_ok(), "无角色主体授权不应 panic");
    let decision = result.unwrap();
    assert!(!decision.is_allow(), "I4: 无角色主体必须 Deny");
}

#[test]
fn i5_decision_deterministic() {
    let registry = build_test_registry();
    let authorizer = RbacAuthorizer::new(registry);

    let principal = Principal {
        id: "deterministic_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["role_0".to_string()],
        enabled: true,
    };

    let ctx = make_ctx("table_0");

    // 重复调用结果必须一致
    let d1 = authorizer.authorize(&principal, &ctx).unwrap();
    let d2 = authorizer.authorize(&principal, &ctx).unwrap();
    assert_eq!(d1, d2, "I5: 决策必须确定性");
}

#[test]
fn i6_rls_config_mapping() {
    let mut rls_config = RlsConfig::new();
    rls_config = rls_config.enable("orders", "tenant_id");
    
    assert_eq!(
        rls_config.column_for("orders"),
        Some("tenant_id"),
        "RLS config 必须正确映射"
    );
    assert_eq!(
        rls_config.column_for("other_table"),
        None,
        "未启用 RLS 的表返回 None"
    );
}

#[test]
fn i7_column_security_super_admin_unfiltered() {
    let mut policy = ColumnSecurityPolicy::new();
    policy = policy.allow_role("test_table", "secret_col", "role_1");
    let security = ColumnSecurity::new(policy);

    // 超管可见所有列
    let mut row: HashMap<String, serde_json::Value> = HashMap::new();
    row.insert("public_col".to_string(), serde_json::json!("public"));
    row.insert("secret_col".to_string(), serde_json::json!("secret"));
    
    let admin = Principal::super_admin("admin");
    let removed = security.filter_row(&mut row, "test_table", &admin);
    
    assert!(removed.is_empty(), "I7: 超管不应被过滤任何列");
    assert!(row.contains_key("public_col"), "public_col 必须保留");
    assert!(row.contains_key("secret_col"), "secret_col 必须保留");
}

#[test]
fn i8_column_security_unpolicy_columns_visible() {
    let mut policy = ColumnSecurityPolicy::new();
    policy = policy.allow_role("test_table", "secret_col", "role_1");
    let security = ColumnSecurity::new(policy);

    // 无策略列对所有角色可见
    let mut row: HashMap<String, serde_json::Value> = HashMap::new();
    row.insert("public_col".to_string(), serde_json::json!("public"));
    row.insert("secret_col".to_string(), serde_json::json!("secret"));
    
    let user = Principal {
        id: "user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["role_2".to_string()], // role_2 没有 secret_col 权限
        enabled: true,
    };
    
    let removed = security.filter_row(&mut row, "test_table", &user);
    
    assert!(
        removed.contains(&"secret_col".to_string()),
        "无权限用户必须被过滤 secret_col"
    );
    assert!(
        row.contains_key("public_col"),
        "public_col 必须保留"
    );
}

#[test]
fn deny_role_cluster_covers_all_tables() {
    let mut registry = RoleRegistry::default();
    
    // deny 规则在 Cluster 级别
    let deny_all = Role {
        name: "deny_all".to_string(),
        permissions: vec![
            pks_auth::rbac::Permission {
                privilege: Privilege::Select,
                resource: Resource::Cluster,
                grantable: false, // deny
            },
        ],
        is_builtin: false,
    };
    registry.register(deny_all);
    
    let authorizer = RbacAuthorizer::new(Arc::new(registry));
    
    let principal = Principal {
        id: "deny_all_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["deny_all".to_string()],
        enabled: true,
    };

    // Cluster 级别的 deny 覆盖所有表
    for table in &["orders", "users", "products", "any_table"] {
        let ctx = make_ctx(table);
        let result = authorizer.authorize(&principal, &ctx).unwrap();
        assert!(!result.is_allow(), "Cluster deny 必须覆盖表 {}", table);
    }
}

#[test]
fn allow_role_with_specific_table_only() {
    let mut registry = RoleRegistry::default();
    
    // allow 规则只在特定表
    let role = Role {
        name: "orders_readonly".to_string(),
        permissions: vec![
            pks_auth::rbac::Permission {
                privilege: Privilege::Select,
                resource: Resource::Table("orders".to_string()),
                grantable: true,
            },
        ],
        is_builtin: false,
    };
    registry.register(role);
    
    let authorizer = RbacAuthorizer::new(Arc::new(registry));
    
    let principal = Principal {
        id: "orders_reader".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["orders_readonly".to_string()],
        enabled: true,
    };

    // orders 表允许
    let ctx_orders = make_ctx("orders");
    let result_orders = authorizer.authorize(&principal, &ctx_orders).unwrap();
    assert!(result_orders.is_allow(), "orders 表必须 Allow");

    // users 表拒绝
    let ctx_users = make_ctx("users");
    let result_users = authorizer.authorize(&principal, &ctx_users).unwrap();
    assert!(!result_users.is_allow(), "users 表必须 Deny");
}

// ============================================================================
// §11.25 权限域确认修复回归：read_write 事务控制授权
//
// 修复前：Begin/Commit/Rollback → TransactionControl 不在任何内置角色域 →
// read_write（有 DML）无法使用显式事务（既有测试全走 super_admin 旁路未暴露）。
// ============================================================================

#[test]
fn i13_read_write_can_use_transactions() {
    let registry = Arc::new(RoleRegistry::default());
    let authorizer = RbacAuthorizer::new(registry);

    let rw = Principal {
        id: "rw_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![pks_auth::rbac::BUILTIN_READ_WRITE.to_string()],
        enabled: true,
    };

    for op in [
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
    ] {
        let ctx = AuthorizationContext {
            operation: op.clone(),
            table: "t".into(),
            row_keys: Vec::new(),
            row_owner_values: Vec::new(),
        };
        let decision = authorizer.authorize(&rw, &ctx).expect("authorize");
        assert!(decision.is_allow(), "read_write must be allowed {:?} (§11.25)", op);
    }
}

#[test]
fn i14_read_only_still_denied_transactions() {
    // 只读角色维持无事务（fail-closed 不变——只读用户无 begin/commit 需求）
    let registry = Arc::new(RoleRegistry::default());
    let authorizer = RbacAuthorizer::new(registry);

    let ro = Principal {
        id: "ro_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![pks_auth::rbac::BUILTIN_READ_ONLY.to_string()],
        enabled: true,
    };

    let ctx = AuthorizationContext {
        operation: DsqpOperation::Begin,
        table: "t".into(),
        row_keys: Vec::new(),
        row_owner_values: Vec::new(),
    };
    let decision = authorizer.authorize(&ro, &ctx).expect("authorize");
    assert!(!decision.is_allow(), "read_only must NOT be allowed Begin (fail-closed)");
}

#[test]
fn i15_public_still_denied_transactions() {
    // public（匿名默认角色）维持无事务
    let registry = Arc::new(RoleRegistry::default());
    let authorizer = RbacAuthorizer::new(registry);

    let anon = Principal {
        id: "anon".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![pks_auth::rbac::BUILTIN_PUBLIC.to_string()],
        enabled: true,
    };

    let ctx = AuthorizationContext {
        operation: DsqpOperation::Begin,
        table: "t".into(),
        row_keys: Vec::new(),
        row_owner_values: Vec::new(),
    };
    let decision = authorizer.authorize(&anon, &ctx).expect("authorize");
    assert!(!decision.is_allow(), "public must NOT be allowed Begin (fail-closed)");
}
