//! grant_revoke_tests — GRANT/REVOKE 直连 RBAC（审计缺口 #7，2026-09-29 补齐）。
//!
//! 验证：SQL 层 `GRANT/REVOKE` 真正落到 `PksDb` 持有的 `RoleRegistry`
//! （与 DSQP admin API 同源），而非报错或静默忽略。

#![cfg(test)]
use super::*;
use crate::auth::rbac::{Privilege as RbacPrivilege, Resource as RbacResource, Role};

#[tokio::test]
async fn grant_revoke_updates_role_registry() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    let reg = db.role_registry();

    // 预置一个自定义角色
    reg.create_role(Role {
        name: "r1".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .expect("create role");

    // GRANT SELECT ON TABLE t1 TO r1 → 落到角色权限集
    router
        .execute("GRANT SELECT ON TABLE t1 TO r1")
        .await
        .expect("grant should succeed");
    let held = reg
        .get("r1")
        .expect("role exists")
        .permissions
        .iter()
        .any(|p| {
            p.privilege == RbacPrivilege::Select
                && p.resource == RbacResource::Table("t1".into())
        });
    assert!(held, "GRANT 后 r1 应持有 SELECT ON TABLE t1");

    // REVOKE SELECT ON TABLE t1 FROM r1 → 移除该权限
    router
        .execute("REVOKE SELECT ON TABLE t1 FROM r1")
        .await
        .expect("revoke should succeed");
    let held_after = reg
        .get("r1")
        .expect("role exists")
        .permissions
        .iter()
        .any(|p| {
            p.privilege == RbacPrivilege::Select
                && p.resource == RbacResource::Table("t1".into())
        });
    assert!(!held_after, "REVOKE 后 r1 不应再持有 SELECT ON TABLE t1");
}

#[tokio::test]
async fn grant_all_on_table_grants_object_privileges() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    let reg = db.role_registry();

    reg.create_role(Role {
        name: "rw".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .expect("create role");

    router
        .execute("GRANT ALL ON TABLE t2 TO rw")
        .await
        .expect("grant all");
    let perms: Vec<_> = reg
        .get("rw")
        .expect("role exists")
        .permissions
        .iter()
        .filter(|p| p.resource == RbacResource::Table("t2".into()))
        .map(|p| p.privilege)
        .collect();
    assert!(
        perms.contains(&RbacPrivilege::Select)
            && perms.contains(&RbacPrivilege::Insert)
            && perms.contains(&RbacPrivilege::Update)
            && perms.contains(&RbacPrivilege::Delete),
        "GRANT ALL 应授予该表的对象级 SELECT/INSERT/UPDATE/DELETE"
    );
}

#[tokio::test]
async fn grant_to_nonexistent_role_errors() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 不存在的角色 → 报错（诚实，而非静默）
    let res = router
        .execute("GRANT SELECT ON TABLE t3 TO no_such_role")
        .await;
    assert!(res.is_err(), "授予不存在的角色必须报错");
}

// ── P1-F：列级 GRANT 语法桥（GRANT SELECT (c) ON t）────────────────────────

fn col_user(roles: &[&str]) -> crate::auth::Principal {
    crate::auth::Principal {
        id: format!("colgrant-{}", roles.join("+")),
        kind: crate::auth::PrincipalKind::User,
        tenant_id: None,
        roles: roles.iter().map(|s| s.to_string()).collect(),
        enabled: true,
    }
}

/// 列授权落 RBAC：GRANT SELECT (a, b) ON t TO r → Column(t,a)/Column(t,b) 入权限集。
#[tokio::test]
async fn grant_with_columns_lands_column_resources() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    let reg = db.role_registry();
    reg.create_role(Role {
        name: "hr".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .expect("create role");

    router
        .execute("GRANT SELECT (salary, dept) ON employees TO hr")
        .await
        .expect("column grant should succeed");

    let perms = reg.get("hr").expect("role").permissions;
    let has = |t: &str, c: &str| {
        perms.iter().any(|p| {
            p.privilege == RbacPrivilege::Select
                && p.resource == RbacResource::Column(t.into(), c.into())
        })
    };
    assert!(has("employees", "salary"), "Column(employees,salary) 应入权限集: {perms:?}");
    assert!(has("employees", "dept"), "Column(employees,dept) 应入权限集");
    // 表级授权不落（列语法 ≠ 整表授权）
    assert!(
        !perms.iter().any(|p| p.resource == RbacResource::Table("employees".into())),
        "列语法不应产生表级授权"
    );

    // REVOKE 对称移除
    router
        .execute("REVOKE SELECT (salary) ON employees FROM hr")
        .await
        .expect("column revoke should succeed");
    let perms = reg.get("hr").expect("role").permissions;
    assert!(
        !perms.iter().any(|p| p.resource == RbacResource::Column("employees".into(), "salary".into())),
        "REVOKE 后 Column(employees,salary) 应移除"
    );
    assert!(
        perms.iter().any(|p| p.resource == RbacResource::Column("employees".into(), "dept".into())),
        "REVOKE 单列不影响其它列授权"
    );
}

/// 执行期裁定三态：授权列可查 / 未授权列拒 / REVOKE 后拒。
/// （enforce_rbac 只在 rbac_enforced 时走——enforcing router + Principal scope。
/// 建表/INSERT 走 super_admin scope——tokio 多测试共享 worker 线程，其它测试
/// 遗留的 task-local 身份会污染匿名准备路径。）
#[tokio::test]
async fn column_grant_enforces_projection_scope() {
    use crate::auth::principal_context::scope_with_auth;
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    // 建表 + 数据（super_admin scope 准备）
    let prep = PksSqlRouter::new(Arc::clone(&db));
    let admin = crate::auth::Principal::super_admin("prep");
    scope_with_auth(Some(admin), None, async {
        prep.execute("CREATE TABLE employees (id BIGINT PRIMARY KEY, salary BIGINT, dept VARCHAR(16))")
            .await
            .expect("create");
        prep.execute("INSERT INTO employees VALUES (1, 100, 'eng')").await
            .expect("insert");
    })
    .await;

    let reg = db.role_registry();
    reg.create_role(Role {
        name: "hr".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .expect("create role");
    let grant_router = PksSqlRouter::new(Arc::clone(&db));
    grant_router
        .execute("GRANT SELECT (salary) ON employees TO hr")
        .await
        .expect("column grant");

    // enforcing router + hr 身份
    let enforcing = PksSqlRouter::new_enforcing(Arc::clone(&db));
    let user = col_user(&["hr"]);

    // ① 授权列投影：放行
    let r = scope_with_auth(Some(user.clone()), None, enforcing.execute("SELECT salary FROM employees WHERE id = 1")).await;
    assert!(r.is_ok(), "授权列投影应放行: {r:?}");

    // ② 未授权列：拒绝
    let r = scope_with_auth(Some(user.clone()), None, enforcing.execute("SELECT dept FROM employees")).await;
    assert!(r.is_err(), "未授权列必须拒绝");

    // ③ 混合列（授权+未授权）：拒绝
    let r = scope_with_auth(Some(user.clone()), None, enforcing.execute("SELECT salary, dept FROM employees")).await;
    assert!(r.is_err(), "混合投影含未授权列必须拒绝");

    // ④ SELECT *：fail-closed 拒（无法证明列域）
    let r = scope_with_auth(Some(user.clone()), None, enforcing.execute("SELECT * FROM employees")).await;
    assert!(r.is_err(), "SELECT * 在列授权下应 fail-closed 拒绝");

    // ⑤ REVOKE 后：连授权列也拒（无任何权限落空）
    grant_router
        .execute("REVOKE SELECT (salary) ON employees FROM hr")
        .await
        .expect("revoke");
    let r = scope_with_auth(Some(user), None, enforcing.execute("SELECT salary FROM employees WHERE id = 1")).await;
    assert!(r.is_err(), "REVOKE 后授权列也应拒绝");
}
