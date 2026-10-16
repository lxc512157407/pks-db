//! policy_tests — CREATE/DROP POLICY 直连 SQL RLS 策略注册表
//! （plan63 权限面收尾，2026-10-15）。
//!
//! 验证面（照 grant_revoke_tests 模式）：
//! 1. SQL 层 `CREATE POLICY` 真正落到 `PksDb.sql_policy_registry`
//!    （RlsHook 的 SqlRlsGate 读同一份实例）；
//! 2. 同表同名冲突诚实拒绝；
//! 3. `AS RESTRICTIVE` / `TO CURRENT_USER` / 普通列 USING 诚实拒绝
//!    （支持面登记在编译桥注释）；
//! 4. `DROP POLICY` 移除；不存在时无 IF EXISTS 报错、有 IF EXISTS 幂等；
//! 5. `DROP TABLE` 级联清理该表策略；
//! 6. 谓词端到端：策略对 (principal, owner) 的放行/拒绝判定
//!    （直接驱动编译产物，不经钩子链——钩子链装配在 engine 侧 e2e 覆盖）。

#![cfg(test)]
use super::*;
use pks_auth::{PolicyExpr, PolicyValue, SqlPolicyRegistry};

fn test_db() -> Arc<PksDb> {
    Arc::new(PksDb::open_memory().expect("open_memory"))
}

#[tokio::test]
async fn create_policy_registers_in_registry() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT, name TEXT)")
        .await
        .expect("create table");
    router
        .execute("CREATE POLICY p1 ON t1 FOR SELECT USING (_pks_owner = current_user())")
        .await
        .expect("create policy");
    let policies = db.sql_policy_registry().policies_for("t1");
    assert_eq!(policies.len(), 1, "CREATE POLICY 后注册表应有 1 条策略");
    assert_eq!(policies[0].name, "p1");
    assert_eq!(policies[0].table, "t1");
    assert!(policies[0].to.is_empty(), "无 TO 子句 = PUBLIC 全体");
}

#[tokio::test]
async fn create_policy_duplicate_name_rejected() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT)")
        .await
        .expect("create table");
    router
        .execute("CREATE POLICY p1 ON t1 USING (true)")
        .await
        .expect("first create ok");
    let dup = router
        .execute("CREATE POLICY p1 ON t1 USING (true)")
        .await;
    assert!(dup.is_err(), "同表同名策略必须拒绝");
    assert!(
        dup.err().unwrap().to_string().contains("already exists"),
        "错误信息应说明同名冲突"
    );
}

#[tokio::test]
async fn create_policy_restrictive_rejected() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT)")
        .await
        .expect("create table");
    let r = router
        .execute("CREATE POLICY p1 ON t1 AS RESTRICTIVE USING (true)")
        .await;
    assert!(r.is_err(), "AS RESTRICTIVE 首版必须诚实拒绝");
}

#[tokio::test]
async fn create_policy_non_owner_column_rejected() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT, tenant_id TEXT)")
        .await
        .expect("create table");
    let r = router
        .execute("CREATE POLICY p1 ON t1 USING (tenant_id = 'a')")
        .await;
    assert!(
        r.is_err(),
        "普通列在 RLS 闸门不可读（行数据未加载），必须拒绝"
    );
    let msg = r.err().unwrap().to_string();
    assert!(msg.contains("not readable"), "错误应说明闸门不可读，got: {msg}");
}

#[tokio::test]
async fn drop_policy_removes_from_registry() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT)")
        .await
        .expect("create table");
    router
        .execute("CREATE POLICY p1 ON t1 USING (true)")
        .await
        .expect("create");
    router
        .execute("DROP POLICY p1 ON t1")
        .await
        .expect("drop policy");
    assert!(
        db.sql_policy_registry().policies_for("t1").is_empty(),
        "DROP POLICY 后注册表应清空"
    );
}

#[tokio::test]
async fn drop_policy_missing_errors_and_if_exists_ok() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT)")
        .await
        .expect("create table");
    // 无 IF EXISTS + 不存在 → 报错
    let r = router.execute("DROP POLICY nope ON t1").await;
    assert!(r.is_err(), "DROP 不存在的策略（无 IF EXISTS）必须报错");
    // IF EXISTS + 不存在 → 幂等成功
    router
        .execute("DROP POLICY IF EXISTS nope ON t1")
        .await
        .expect("DROP POLICY IF EXISTS 不存在时幂等成功");
}

#[tokio::test]
async fn drop_table_cascades_policies() {
    let db = test_db();
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t1 (id INT)")
        .await
        .expect("create table");
    router
        .execute("CREATE POLICY p1 ON t1 USING (true)")
        .await
        .expect("create");
    router
        .execute("DROP TABLE t1")
        .await
        .expect("drop table");
    assert!(
        db.sql_policy_registry().policies_for("t1").is_empty(),
        "DROP TABLE 必须级联清理该表策略（防表重建后幽灵策略复活）"
    );
}

// ── 谓词求值端到端（编译产物直驱，不经钩子链）──────────────────────

#[test]
fn policy_expr_owner_equals_current_user() {
    // _pks_owner = current_user() 语义：owner 匹配主体 id 才放行
    let expr = PolicyExpr::Cmp(
        PolicyValue::RowOwner,
        pks_auth::PolicyCmpOp::Eq,
        PolicyValue::PrincipalId,
    );
    let alice = crate::auth::Principal::super_admin("alice");
    let bob = crate::auth::Principal::super_admin("bob");

    let owner_alice = serde_json::json!("alice");
    assert!(expr.eval(&alice, Some(&owner_alice)), "自己的行放行");
    assert!(!expr.eval(&bob, Some(&owner_alice)), "他人的行拒绝");
    assert!(!expr.eval(&alice, None), "无 owner（行缺失）拒绝——fail-closed");
}

#[test]
fn policy_registry_permissive_or_semantics() {
    // 两策略 OR：p_public 恒真（PUBLIC）+ p_role 受众限定——命中受众即有放行面
    let reg = SqlPolicyRegistry::new();
    reg.create(pks_auth::SqlPolicyDef {
        name: "p_public".into(),
        table: "t".into(),
        to: vec![],
        expr: PolicyExpr::Const(true),
    })
    .expect("create 1");
    reg.create(pks_auth::SqlPolicyDef {
        name: "p_block".into(),
        table: "t".into(),
        to: vec!["auditor".into()],
        expr: PolicyExpr::Const(false),
    })
    .expect("create 2");

    // gate 端到端：engine 侧 SqlRlsGate 不在本 crate——用注册表 + 谓词树
    // 验证 OR 聚合语义（engine 侧 hook e2e 在 pks-engine coverage 覆盖）
    let policies = reg.policies_for("t");
    assert_eq!(policies.len(), 2);
    let auditor = crate::auth::Principal {
        roles: vec!["auditor".into()],
        ..crate::auth::Principal::super_admin("a1")
    };
    let applicable: Vec<_> = policies.iter().filter(|p| p.applies_to(&auditor)).collect();
    assert_eq!(applicable.len(), 2, "auditor 命中两条策略受众");
    let any_allow = applicable.iter().any(|p| p.expr.eval(&auditor, None));
    assert!(any_allow, "任一策略为真即放行（PERMISSIVE OR）");

    // deny-by-default：表有策略但主体无受众命中 → 无放行面
    let outsider = crate::auth::Principal::super_admin("x");
    let applicable_out: Vec<_> = policies.iter().filter(|p| p.applies_to(&outsider)).collect();
    // p_public 是 PUBLIC（空 to）→ outsider 也命中。构造纯受众限定验证默认拒：
    let reg2 = SqlPolicyRegistry::new();
    reg2.create(pks_auth::SqlPolicyDef {
        name: "only".into(),
        table: "t2".into(),
        to: vec!["admin".into()],
        expr: PolicyExpr::Const(true),
    })
    .expect("create");
    let t2_policies = reg2.policies_for("t2");
    let t2: Vec<_> = t2_policies
        .iter()
        .filter(|p| p.applies_to(&outsider))
        .collect();
    assert!(t2.is_empty(), "无受众命中的主体：deny-by-default");
}
