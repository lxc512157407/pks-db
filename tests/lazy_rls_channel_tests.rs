// P3（RLS lazy 通道）回归：lazy 表上归属过滤不再 fail-closed 拒绝，
// 改走 chunk 层 owner 白名单裁剪（PksScanExec::with_owner_allowed）。
//
// 矩阵：
// - 非 owner 档（off）→ 不注入，全表可见（原有行为不变）
// - owner 档非超管 → 只见自己归属的行（跨租户行被裁掉）
// - owner 档超管 → 全表可见（豁免）
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, PrincipalKind, scope_principal};
use std::sync::Arc;

fn user(id: &str, tenant: &str) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::User,
        tenant_id: Some(tenant.into()),
        // read_write 内置角色：Cluster 级 Insert/Select（S23.0 授权门 fail-closed，
        // 无 Authorizer 时非超管 DML 被拒——测试注入 RbacAuthorizer 走正门）
        roles: vec!["read_write".to_string()],
        enabled: true,
    }
}

/// lazy 库：open_path_lazy 打开（plan36 lazy 模式，磁盘数据走 LazyPaxSource）。
/// 归属列在 owner 档建表时自动注入（owner_stamp 盖章）。
async fn setup_lazy_db(dir: &std::path::Path) -> Arc<PksDb> {
    // owner 档 + lazy 打开
    pks_db::auth::set_rls_mode(pks_db::auth::RlsMode::Owner);
    let db = Arc::new(PksDb::open_path_lazy(dir).expect("open lazy"));
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::clone(&db));

    // 超管身份建表 + 插两租户数据（盖章按当前 principal）
    for s in [
        "CREATE TABLE lr_tab(pk INTEGER PRIMARY KEY, v INTEGER)",
        // alice(t1) 的两行 + bob(t2) 的两行——owner 由插入者身份决定
    ] {
        pks_db::auth::scope_principal(Some(Principal::super_admin("setup")), async {
            router.execute_rows(s).await.expect(s)
        })
        .await;
    }
    for (p, v) in [("t1:alice", 1), ("t1:alice", 2), ("t2:bob", 3), ("t2:bob", 4)] {
        // 用对应租户身份插入，使归属列为该租户
        let (tenant, id) = p.split_once(':').unwrap();
        let principal = user(id, tenant);
        let sql = format!("INSERT INTO lr_tab (pk, v) VALUES ({v}, {v})");
        pks_db::auth::scope_principal(Some(principal), async {
            router.execute_rows(&sql).await.expect("insert")
        })
        .await;
    }
    db
}

/// owner 档：非超管在 lazy 表上只见自己租户的行（chunk 层白名单裁剪）。
#[tokio::test]
async fn lazy_rls_filters_cross_tenant_rows() {
    let dir = tempfile::tempdir().expect("dir");
    let db = setup_lazy_db(dir.path()).await;
    let router = pks_db::datafusion::PksSqlRouter::new(db);

    let rows = pks_db::auth::scope_principal(
        Some(user("alice", "t1")),
        router.execute_rows("SELECT v FROM lr_tab ORDER BY v"),
    )
    .await
    .expect("select");

    let vals: Vec<i64> = rows
        .iter()
        .filter_map(|r| r["v"].as_i64())
        .collect();
    assert_eq!(vals, vec![1, 2], "t1:alice 只应见到自己归属的行（1,2），实际 {vals:?}");
}

/// owner 档：超管豁免——全表可见。
#[tokio::test]
async fn lazy_rls_super_admin_sees_all() {
    let dir = tempfile::tempdir().expect("dir");
    let db = setup_lazy_db(dir.path()).await;
    let router = pks_db::datafusion::PksSqlRouter::new(db);

    let rows = pks_db::auth::scope_principal(
        Some(Principal::super_admin("root")),
        router.execute_rows("SELECT v FROM lr_tab ORDER BY v"),
    )
    .await
    .expect("select");

    let vals: Vec<i64> = rows
        .iter()
        .filter_map(|r| r["v"].as_i64())
        .collect();
    assert_eq!(vals, vec![1, 2, 3, 4], "超管应见全部 4 行，实际 {vals:?}");
}
