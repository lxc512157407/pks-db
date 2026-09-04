//! RLS 租户隔离越权场景矩阵测试（plan41 #17 增强）
//!
//! 覆盖 apply_rls_filters 的越权检测：
//! - 越权：用户显式传 tenant 列值 ≠ 自己的 tenant_id → Err
//! - 非字符串 tenant 值（数字/布尔/对象/数组/null）→ Err
//! - 匹配字符串 → Ok(true)
//! - 无 tenant 条件 → 注入
//! - 超管（无 tenant_id）→ Ok(false) 跳过
//! - 无 principal 上下文 → fail-closed Err
//!
//! 运行：`cargo test -p pks-auth --test rls_tenant_isolation_tests -- --test-threads=2`

use pks_auth::rls::{apply_rls_filters, RlsConfig};
use pks_auth::Principal;
use std::collections::HashMap;

fn tenant_principal(tenant: &str) -> Principal {
    Principal {
        id: format!("user@{}", tenant),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: Some(tenant.into()),
        roles: vec![],
        enabled: true,
    }
}

// ── 越权拒绝测试 ─────────────────────────────────────────────────

/// 用户显式传 tenant 列值 ≠ 自己的 tenant_id → 必须拒绝
#[tokio::test]
async fn rejects_tenant_mismatch() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    // 用户试图访问 tenant-2 的数据
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("tenant_id".to_string(), serde_json::json!("tenant-2"));

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "tenant 不匹配必须拒绝");
    let err = result.unwrap_err();
    assert!(
        format!("{:?}", err).contains("tenant"),
        "错误信息应提及 tenant: {:?}",
        err
    );
}

/// 用户传空字符串 tenant 而自己 tenant_id 非空 → 拒绝
#[tokio::test]
async fn rejects_empty_string_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("tenant_id".to_string(), serde_json::json!(""));

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "空字符串 tenant 必须拒绝");
}

// ── 非字符串 tenant 值测试 ────────────────────────────────────────

/// 数字 tenant_id 必须拒绝
#[tokio::test]
async fn rejects_numeric_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("tenant_id".to_string(), serde_json::json!(123));

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "数字 tenant 必须拒绝");
}

/// 布尔 tenant_id 必须拒绝
#[tokio::test]
async fn rejects_boolean_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("tenant_id".to_string(), serde_json::json!(true));

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "布尔 tenant 必须拒绝");
}

/// 对象 tenant_id 必须拒绝
#[tokio::test]
async fn rejects_object_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert(
        "tenant_id".to_string(),
        serde_json::json!({"id": "tenant-1"}),
    );

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "对象 tenant 必须拒绝");
}

/// 数组 tenant_id 必须拒绝
#[tokio::test]
async fn rejects_array_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert(
        "tenant_id".to_string(),
        serde_json::json!(["tenant-1", "tenant-2"]),
    );

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "数组 tenant 必须拒绝");
}

/// Null tenant_id 必须拒绝
#[tokio::test]
async fn rejects_null_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("tenant_id".to_string(), serde_json::Value::Null);

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_err(), "Null tenant 必须拒绝");
}

// ── 合法场景测试 ─────────────────────────────────────────────────

/// 匹配的字符串 tenant → 放行（无需注入）
#[tokio::test]
async fn allows_matching_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("tenant_id".to_string(), serde_json::json!("tenant-1"));

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_ok(), "匹配的 tenant 必须放行");
    assert_eq!(result.unwrap(), true, "已存在匹配条件应返回 true");
}

/// 无 tenant 条件 → 自动注入
#[tokio::test]
async fn injects_tenant_when_absent() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    // 不设置 tenant_id

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_ok(), "无 tenant 条件必须注入");
    assert!(
        result.unwrap(),
        "注入成功应返回 true"
    );
    assert_eq!(
        filters.get("tenant_id"),
        Some(&serde_json::json!("tenant-1")),
        "应注入当前用户的 tenant"
    );
}

/// 超管（无 tenant_id）→ 跳过 RLS
#[tokio::test]
async fn skips_rls_for_super_admin() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let super_admin = Principal::super_admin("admin");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();

    let result = pks_auth::principal_context::scope_with_auth(Some(super_admin), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_ok(), "超管应跳过 RLS");
    assert_eq!(result.unwrap(), false, "跳过应返回 false");
    assert!(
        filters.is_empty(),
        "超管不应注入任何 tenant 条件"
    );
}

/// 无 tenant_id 的非超管 → 视为超管跳过（无租户 = 全局访问）
#[tokio::test]
async fn skips_rls_for_no_tenant() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = Principal {
        id: "no_tenant_user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None, // 无租户
        roles: vec![],
        enabled: true,
    };

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        apply_rls_filters(&mut filters, "orders", &cfg)
    })
    .await;

    assert!(result.is_ok(), "无租户主体应跳过 RLS");
    assert_eq!(result.unwrap(), false, "跳过应返回 false");
}

// ── fail-closed 边界测试 ─────────────────────────────────────────

/// 无 principal 上下文 → fail-closed 拒绝
#[tokio::test]
async fn fail_closed_without_principal() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();

    // 不设置 principal context
    let result = apply_rls_filters(&mut filters, "orders", &cfg);

    assert!(result.is_err(), "无 principal 必须 fail-closed");
    let err = result.unwrap_err();
    assert!(
        format!("{:?}", err).contains("RLS") || format!("{:?}", err).contains("principal"),
        "错误应提及 RLS 或 principal: {:?}",
        err
    );
}

/// 表未启用 RLS → 直接跳过
#[tokio::test]
async fn skips_unenabled_table() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();

    let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        // orders 表在 RLS config 中，但 users 表不在
        apply_rls_filters(&mut filters, "users", &cfg)
    })
    .await;

    assert!(result.is_ok(), "未启用 RLS 的表应跳过");
    assert_eq!(result.unwrap(), false, "跳过应返回 false");
    assert!(
        filters.is_empty(),
        "未启用 RLS 的表不应注入任何条件"
    );
}

/// 多次越权尝试必须全部拒绝（幂等性）
#[tokio::test]
async fn consistent_rejection_on_repeated_mismatch() {
    let cfg = RlsConfig::new().enable("orders", "tenant_id");
    let principal = tenant_principal("tenant-1");

    // 第一次尝试越权
    {
        let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
        filters.insert("tenant_id".to_string(), serde_json::json!("tenant-2"));

        let result = pks_auth::principal_context::scope_with_auth(Some(principal.clone()), None, async {
            apply_rls_filters(&mut filters, "orders", &cfg)
        })
        .await;

        assert!(result.is_err(), "第一次越权必须拒绝");
    }

    // 第二次尝试越权（验证结果一致）
    {
        let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
        filters.insert("tenant_id".to_string(), serde_json::json!("tenant-3"));

        let result = pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
            apply_rls_filters(&mut filters, "orders", &cfg)
        })
        .await;

        assert!(result.is_err(), "第二次越权必须拒绝");
    }
}
