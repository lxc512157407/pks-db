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
