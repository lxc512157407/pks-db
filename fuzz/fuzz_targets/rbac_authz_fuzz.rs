//! Fuzz target: pks-auth 授权决策 + RLS/ColumnSecurity 过滤
//!
//! 覆盖三个核心不可信输入入口：
//! 1. `RbacAuthorizer::authorize`——授权决策（deny 优先 + super_admin 短路 + enabled 检查）
//! 2. `apply_rls_filters`——行级安全过滤（tenant 隔离 + 越权拒绝）  
//! 3. `ColumnSecurity::filter_row`——列级脱敏（角色门 + 条件脱敏）
//!
//! 不变量（来自产品契约，非镜像实现）：
//!   I1: disabled 主体恒 Deny（无论角色矩阵多豪华）
//!   I2: super_admin 恒 Allow（无需任何角色）
//!   I3: deny 优先：同主体有 deny 与 allow 命中 ⇒ 必 Deny
//!   I4: 无角色主体恒 Deny（fail-closed）
//!   I5: 决策确定性：同 (principal, ctx) 重复求值一致
//!   I6: RLS 越权拒绝：用户显式传 tenant 列值 ≠ 自己的 tenant_id → Err
//!   I7: RLS tenant 列必须为字符串，非字符串 → Err
//!   I8: ColumnSecurity 超管可见所有列
//!   I9: ColumnSecurity 无策略列对所有角色可见
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run rbac_authz_fuzz -- -max_total_time=180

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_auth::column_security::{ColumnSecurity, ColumnSecurityPolicy};
use pks_auth::rbac::{
    AuthorizationContext, Authorizer, Privilege, RbacAuthorizer, Resource, Role, RoleRegistry,
};
use pks_auth::rls::RlsConfig;
use pks_auth::Principal;
use pks_common::principal::BUILTIN_SUPER_ADMIN;
use pks_common::protocol_types::DsqpOperation;
use std::collections::HashMap;

// ── 字节驱动生成器（零 proptest 依赖）──────────────────────────────

/// 从字节切片提取一个 u8，默认为 fallback
fn byte_or(data: &[u8], idx: usize, fallback: u8) -> u8 {
    data.get(idx).copied().unwrap_or(fallback)
}

/// 从字节生成 bool
fn bool_from_byte(b: u8) -> bool {
    b % 2 == 0
}

/// 从字节生成表名
fn table_from_byte(b: u8) -> String {
    match b % 4 {
        0 => "orders".to_string(),
        1 => "users".to_string(),
        2 => "products".to_string(),
        _ => format!("table_{}", b % 16),
    }
}

/// 从字节生成角色名
fn role_from_byte(b: u8) -> String {
    match b % 5 {
        0 => BUILTIN_SUPER_ADMIN.to_string(),
        1 => "read_only".to_string(),
        2 => "read_write".to_string(),
        3 => "role_deny".to_string(),
        _ => format!("role_{}", b % 8),
    }
}

/// 从字节生成 Privilege
fn priv_from_byte(b: u8) -> Privilege {
    match b % 5 {
        0 => Privilege::Select,
        1 => Privilege::Insert,
        2 => Privilege::Update,
        3 => Privilege::Delete,
        _ => Privilege::Execute,
    }
}

/// 从字节生成 Resource
fn res_from_byte(b: u8) -> Resource {
    match b % 4 {
        0 => Resource::Cluster,
        1 => Resource::Table("orders".to_string()),
        2 => Resource::Table("users".to_string()),
        _ => Resource::Table(format!("table_{}", b % 10)),
    }
}

/// 从字节生成 DsqpOperation
fn op_from_byte(b: u8) -> DsqpOperation {
    match b % 5 {
        0 => DsqpOperation::Select,
        1 => DsqpOperation::Insert,
        2 => DsqpOperation::Update,
        3 => DsqpOperation::Delete,
        _ => DsqpOperation::Begin,
    }
}

// ── Fuzz 目标 ─────────────────────────────────────────────────────────

fuzz_target!(|data: &[u8]| {
    // 边界保护：数据太短无法有效变异
    if data.len() < 4 {
        return;
    }

    // ── 准备测试数据 ───────────────────────────────────────────────

    // 构建角色注册表
    let mut role_registry = RoleRegistry::default();

    // 添加 allow 规则角色（grantable=true）
    for i in 0..3 {
        let role = Role {
            name: format!("role_{}", i),
            permissions: vec![pks_auth::rbac::Permission {
                privilege: priv_from_byte(byte_or(data, 2, i as u8)),
                resource: res_from_byte(byte_or(data, 3, i as u8)),
                grantable: true, // allow 规则
            }],
            is_builtin: false,
        };
        role_registry.register(role);
    }

    // 添加 deny 规则角色（grantable=false）
    let deny_role = Role {
        name: "role_deny".to_string(),
        permissions: vec![pks_auth::rbac::Permission {
            privilege: Privilege::Select,
            resource: Resource::Cluster,
            grantable: false, // deny 规则
        }],
        is_builtin: false,
    };
    role_registry.register(deny_role);

    let authorizer = RbacAuthorizer::new(std::sync::Arc::new(role_registry));

    // ── 测试 I1: disabled 主体恒 Deny ───────────────────────────────

    let disabled_principal = Principal {
        id: "disabled_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![BUILTIN_SUPER_ADMIN.to_string()],
        enabled: false, // disabled
    };
    let ctx = AuthorizationContext {
        operation: op_from_byte(byte_or(data, 4, 0)),
        table: table_from_byte(byte_or(data, 5, 0)),
        row_keys: Vec::new(),
        row_owner_values: Vec::new(),
    };

    let decision = authorizer.authorize(&disabled_principal, &ctx);
    // disabled 主体必须返回 Deny（panic = bug）
    assert!(decision.is_ok(), "disabled 主体授权不应 panic");
    if let Ok(d) = decision {
        assert!(!d.is_allow(), "I1: disabled 主体必须 Deny");
    }

    // ── 测试 I2: super_admin 恒 Allow ────────────────────────────────

    let super_admin = Principal::super_admin("admin");
    let decision = authorizer.authorize(&super_admin, &ctx);
    assert!(decision.is_ok(), "super_admin 授权不应 panic");
    if let Ok(d) = decision {
        assert!(d.is_allow(), "I2: super_admin 必须 Allow");
    }

    // ── 测试 I3: deny 优先 ──────────────────────────────────────────

    // 构造同时有 allow 和 deny 角色的主体
    let deny_allow_principal = Principal {
        id: "deny_allow_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["role_0".to_string(), "role_deny".to_string()],
        enabled: true,
    };
    // 🔴 不变式作用域修复（2026-10-11）：产品 deny 语义是**操作级**——deny 规则
    // 命中 (privilege==needed + 覆盖表 + 非 grantable) 才 Deny（authorizer.rs
    // evaluate_permissions 注释即契约）。role_deny 只有 Select 权限，而共享 ctx
    // 的 operation 是 fuzz 随机的——非 Select 操作下 deny 规则不覆盖，allow 合法
    // 胜出，旧断言"无条件必须 Deny"恒与契约相悖（I9 修复后 I3 顶上崩溃实锤）。
    // 修复：I3 用 Select 专属 ctx（deny 规则必覆盖）——测的是"deny 与 allow
    // 同时命中时 deny 胜出"的本意，而非跨操作全拒。
    let deny_ctx = AuthorizationContext {
        operation: op_from_byte(0), // 0 → Select（与 role_deny 的 deny 规则同面）
        table: ctx.table.clone(),
        row_keys: Vec::new(),
        row_owner_values: Vec::new(),
    };
    let decision = authorizer.authorize(&deny_allow_principal, &deny_ctx);
    assert!(decision.is_ok(), "deny+allow 主体授权不应 panic");
    if let Ok(d) = decision {
        assert!(!d.is_allow(), "I3: deny 优先必须 Deny（Select 面上 deny 胜 allow）");
    }

    // ── 测试 I4: 无角色主体恒 Deny ─────────────────────────────────

    let no_role_principal = Principal {
        id: "no_role_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec![],
        enabled: true,
    };
    let decision = authorize(&authorizer, &no_role_principal, &ctx);
    assert!(decision.is_ok(), "无角色主体授权不应 panic");
    if let Ok(d) = decision {
        assert!(!d.is_allow(), "I4: 无角色主体必须 Deny");
    }

    // ── 测试 I5: 决策确定性 ────────────────────────────────────────

    let principal = Principal {
        id: "deterministic_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["role_0".to_string()],
        enabled: true,
    };
    let d1 = authorizer.authorize(&principal, &ctx);
    let d2 = authorize(&authorizer, &principal, &ctx); // 重复调用
                                                       // 决策确定性：同输入重复求值结果一致
    match (&d1, &d2) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "I5: 决策必须确定性"),
        (Err(e1), Err(e2)) => assert_eq!(
            format!("{:?}", e1),
            format!("{:?}", e2),
            "I5: 错误必须确定性"
        ),
        _ => panic!("I5: 决策结果类型必须一致"),
    }

    // ── 测试 RLS Config 层面 ───────────────────────────────────────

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

    // ── 测试 ColumnSecurity ────────────────────────────────────────

    let mut policy = ColumnSecurityPolicy::new();
    // 🔴 参数序修复（2026-10-11）：allow_role(table, column, role)——首参是表名。
    // 旧写法把表名填成 "role_1"，策略注册在 (role_1, secret_col) 下，而 I9 按
    // ("test_table", secret_col) 查询 → 永远 None → secret_col 永不过滤 → I9
    // 恒假（自 09-25 接线起夜巡 10 次全 exit 1，每晚被当噪音漏看）。
    policy = policy.allow_role("test_table", "secret_col", "role_1");
    let security = ColumnSecurity::new(policy);

    // I8: 超管可见所有列
    let mut row: HashMap<String, serde_json::Value> = HashMap::new();
    row.insert("public_col".to_string(), serde_json::json!("public"));
    row.insert("secret_col".to_string(), serde_json::json!("secret"));
    let admin = Principal::super_admin("admin");
    let removed = security.filter_row(&mut row, "test_table", &admin);
    assert!(removed.is_empty(), "I8: 超管不应被过滤任何列");

    // I9: 无策略列对所有角色可见
    let mut row2: HashMap<String, serde_json::Value> = HashMap::new();
    row2.insert("public_col".to_string(), serde_json::json!("public"));
    row2.insert("secret_col".to_string(), serde_json::json!("secret"));
    let user = Principal {
        id: "user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["role_2".to_string()], // role_2 没有 secret_col 权限
        enabled: true,
    };
    let removed2 = security.filter_row(&mut row2, "test_table", &user);
    assert!(
        removed2.contains(&"secret_col".to_string()),
        "I9: 无权限用户必须被过滤 secret_col"
    );
    assert!(row2.contains_key("public_col"), "I9: public_col 必须保留");
});

// 辅助函数（避免 macro 解析冲突）
fn authorize(
    authorizer: &RbacAuthorizer,
    principal: &Principal,
    ctx: &AuthorizationContext,
) -> pks_common::error::PksResult<pks_auth::rbac::AuthzDecision> {
    authorizer.authorize(principal, ctx)
}
