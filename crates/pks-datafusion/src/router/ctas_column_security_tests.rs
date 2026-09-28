//! P0-X2 集成回归：CTAS + SQL 别名不得绕过列安全。
//!
//! 物化的新表**无自身列安全策略**；若不在写入存储前按【源列】裁定、按【输出列】
//! 移除，`CREATE TABLE t AS SELECT salary AS x FROM employees` 会把受保护的
//! `salary` 以别名 `x` 落成新表，从而绕过 `ColumnSecurity`。本组锁定该路径已封堵：
//! - 低权限主体 → 受保护源列（别名 `x`）被丢弃；
//! - 授权角色（hr）→ 正常物化；
//! - 未注入策略 → 退化为原行为（不裁剪）。

#![cfg(test)]

use super::*;
use crate::auth::rbac::{Permission, Privilege, Resource, Role};
use crate::auth::{ColumnSecurity, ColumnSecurityPolicy, Principal, PrincipalKind, scope_principal};
use crate::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 给低权限主体所持角色授予 `Insert`（CTAS 末尾的 BulkInsert 需要），
/// 但不影响列安全策略（角色门独立裁定）。RBAC 是操作级、列安全是列级，
/// 二者正交——本测试设定"能写、但看不到 salary 列"的主体。
fn grant_insert(db: &Arc<PksDb>, role: &str) {
    db.role_registry().register(Role {
        name: role.into(),
        permissions: vec![Permission {
            privilege: Privilege::Insert,
            resource: Resource::Cluster,
            grantable: true,
        }],
        is_builtin: false,
    });
}

fn user_principal(roles: &[&str]) -> Principal {
    Principal {
        id: format!("ctas-{}", roles.join("+")),
        kind: PrincipalKind::User,
        tenant_id: None,
        roles: roles.iter().map(|s| s.to_string()).collect(),
        enabled: true,
    }
}

/// 建基表 employees(id PK, salary) + 3 行（salary 是受保护列）。
fn setup() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(EntityDef {
        table_name: "employees".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("create_table");

    let storage = db.storage();
    for i in 1..=3i64 {
        storage
            .insert(
                "employees",
                i,
                HashMap::from([
                    ("id".to_string(), json!(i)),
                    ("salary".to_string(), json!(i * 1000)),
                ]),
            )
            .expect("insert");
    }
    // RBAC 操作级放行（Insert）：让低权限主体能完成 CTAS 的 BulkInsert，
    // 从而把验证焦点落在"列安全是否被别名绕过"上。
    grant_insert(&db, "user");
    grant_insert(&db, "hr");
    db
}

/// 注入列安全策略：employees.salary 仅 hr 可见。
fn router_with_security(db: &Arc<PksDb>) -> PksSqlRouter {
    let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
    PksSqlRouter::new(Arc::clone(db)).with_column_security(ColumnSecurity::new(policy))
}

/// 从 RouteResult 取输出的列名集合（DataFusion / DSQP 两分支）。
fn column_names(result: &RouteResult) -> Vec<String> {
    match result {
        RouteResult::DataFusion(batches) => batches
            .first()
            .map(|b| {
                b.schema()
                    .fields()
                    .iter()
                    .map(|f| f.name().clone())
                    .collect()
            })
            .unwrap_or_default(),
        RouteResult::Dsqp(resp) => resp
            .data
            .first()
            .map(|row| {
                let mut keys: Vec<String> = row.keys().cloned().collect();
                keys.sort();
                keys
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// P0-X2 核心回归：低权限主体经别名隐藏受保护源列，物化前必须丢弃。
#[tokio::test]
async fn ctas_alias_cannot_bypass_column_security() {
    let db = setup();
    let router = router_with_security(&db);

    // 低权限主体（roles=[user]）执行 CTAS：salary AS x 不得落入新表
    scope_principal(Some(user_principal(&["user"])), async {
        router
            .execute("CREATE TABLE t AS SELECT id, salary AS x FROM employees")
            .await
            .expect("low-role CTAS 应被接受");
    })
    .await;

    let admin = Principal::super_admin("ctas-admin");

    // 结果表 t 只含 id（x / salary 均不应存在）
    let cols = scope_principal(Some(admin), async {
        router.execute("SELECT * FROM t").await.expect("select t")
    })
    .await;
    let names = column_names(&cols);
    assert!(names.contains(&"id".to_string()), "id 应保留: {names:?}");
    assert!(
        !names.iter().any(|n| n == "x" || n == "salary"),
        "受保护 salary（别名 x）不应物化进新表: {names:?}"
    );

    // 落库 schema 亦不含受保护列（直查实体定义，佐证确已"物化前"丢弃，
    // 而非靠查询期过滤——新表 t 本无任何列策略）
    let entity = db.get_entity("t").expect("t 应已建表");
    let stored: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    assert!(stored.contains(&"id".to_string()), "id 应保留: {stored:?}");
    assert!(
        !stored.iter().any(|c| c == "x" || c == "salary"),
        "受保护 salary（别名 x）不应出现在新表 schema: {stored:?}"
    );
}

/// 授权角色（hr）执行同样的别名 CTAS → 正常物化，不误删。
#[tokio::test]
async fn ctas_alias_kept_for_authorized_role() {
    let db = setup();
    let router = router_with_security(&db);

    scope_principal(Some(user_principal(&["hr"])), async {
        router
            .execute("CREATE TABLE t2 AS SELECT id, salary AS x FROM employees")
            .await
            .expect("hr CTAS 应被接受");
    })
    .await;

    let admin = Principal::super_admin("ctas-admin");
    let r = scope_principal(Some(admin), async { router.execute("SELECT x FROM t2").await }).await;
    assert!(
        r.is_ok(),
        "hr 主体应能物化并查询受保护列的别名 x: {:?}",
        r.err()
    );
}

/// 未注入任何策略 → CTAS 不做列裁剪（退化为原行为，避免误伤）。
#[tokio::test]
async fn ctas_without_policy_materializes_all_columns() {
    let db = setup();
    let router = PksSqlRouter::new(Arc::clone(&db));

    scope_principal(Some(user_principal(&["user"])), async {
        router
            .execute("CREATE TABLE t3 AS SELECT id, salary AS x FROM employees")
            .await
            .expect("CTAS 应被接受");
    })
    .await;

    let admin = Principal::super_admin("ctas-admin");
    let cols = scope_principal(Some(admin), async {
        router.execute("SELECT * FROM t3").await.expect("select t3")
    })
    .await;
    let names = column_names(&cols);
    assert!(
        names.contains(&"x".to_string()),
        "无策略时别名列 x 应保留: {names:?}"
    );
}
