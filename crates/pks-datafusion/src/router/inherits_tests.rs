//! inherits_tests — `CREATE TABLE ... INHERITS (p)` 父列并入（plan71 三十三，2026-11-01）。
//!
//! 语义边界（BATCH-115 INHERITS 决策沿用，诚实降级）：
//! - ✅ 建表时父表**用户列**并入子表列定义（PG 列序 = 父列先、子列后；
//!   多父按声明序；同名列跳过——PG 同名合并取先声明者）；
//! - ❌ 不实现继承查询面（`SELECT * FROM parent` 不扫子表）——本模块
//!   同时锚定该边界（防未来误当已支持）。
//!
//! 实现通道：sqlparser 0.62 CreateTable 无 inherits 字段（语法静默吞掉），
//! route::parse_inherits_parents 文本级提取（引号感知）。提取器为私有 fn，
//! 边界形态（大小写/引号内/多父）经 router.execute 集成行为等效锚定。

#![cfg(test)]
use super::*;

/// 结果列名（DataFusion 路径取 schema；Dsqp 路径取 columns 字段）。
fn columns_of(out: &RouteResult) -> Vec<String> {
    match out {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b
            .first()
            .map(|batch| batch.schema().fields().iter().map(|f| f.name().clone()).collect())
            .unwrap_or_default(),
        RouteResult::Dsqp(resp) => resp
            .data
            .first()
            .map(|row| row.keys().cloned().collect())
            .unwrap_or_default(),
        RouteResult::Multi(_) => unreachable!("非 CALL 场景"),
    }
}

fn row_count(out: &RouteResult) -> usize {
    match out {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|batch| batch.num_rows()).sum()
        }
        RouteResult::Dsqp(resp) => resp.data.len(),
        RouteResult::Multi(_) => unreachable!("非 CALL 场景"),
    }
}

#[tokio::test]
async fn inherits_merges_parent_columns() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE parent (p1 INTEGER, p2 TEXT)")
        .await
        .expect("create parent");
    router
        .execute("CREATE TABLE child (c1 INTEGER) INHERITS (parent)")
        .await
        .expect("create child");

    // 子表应含父列（先）+ 自列（后）：p1, p2, c1
    let out = router.execute("SELECT * FROM child").await.expect("scan child");
    let cols = columns_of(&out).join(",");
    assert!(
        cols.contains("p1") && cols.contains("p2") && cols.contains("c1"),
        "子表列应并入父列 p1,p2 + 自列 c1，实际: {cols}"
    );
}

#[tokio::test]
async fn inherits_missing_parent_errors() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    let err = router
        .execute("CREATE TABLE c (a INTEGER) INHERITS (no_such_parent)")
        .await;
    assert!(err.is_err(), "父表不存在应响亮报错（fail-closed）");
}

/// 继承查询面**不做**——锚定边界防误读为已支持。
#[tokio::test]
async fn inherits_no_query_side_parent_scan_excludes_child() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router.execute("CREATE TABLE p (a INTEGER)").await.expect("create p");
    router
        .execute("CREATE TABLE c (b INTEGER) INHERITS (p)")
        .await
        .expect("create c");
    // INSERT 走 executor dispatch_guard（RBAC 门）——无主体上下文按
    // anonymous fail-closed 拒。挂 super_admin 主体（等价 http /sql 入口
    // 已认证的语义），本测锚的是"父查询不扫子行"不是权限面。
    let principal = crate::auth::Principal {
        id: "inherits-test-admin".into(),
        kind: crate::auth::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["super_admin".to_string()],
        enabled: true,
    };
    pks_auth::principal_context::scope_with_auth(Some(principal), None, async {
        router.execute("INSERT INTO c (b) VALUES (2)").await.expect("insert child");
    })
    .await;

    // SELECT * FROM parent 不含子表行（诚实降级边界——BATCH-115 决策）
    let out = router.execute("SELECT * FROM p").await.expect("scan parent");
    assert_eq!(row_count(&out), 0, "父表查询不扫子表行（继承查询面非目标——锚定边界）");
}

/// 大小写不敏感 + 多父表并列：`inherits (p1, P2)` 两父列都并入。
#[tokio::test]
async fn inherits_case_insensitive_multi_parents() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router.execute("CREATE TABLE p1 (x INTEGER)").await.expect("p1");
    router.execute("CREATE TABLE p2 (y INTEGER)").await.expect("p2");
    router
        .execute("CREATE TABLE c (z INTEGER) inherits (p1, P2)")
        .await
        .expect("create child");
    let out = router.execute("SELECT * FROM c").await.expect("scan");
    let cols = columns_of(&out).join(",");
    assert!(
        cols.contains("x") && cols.contains("y") && cols.contains("z"),
        "多父并列（含小写 inherits）应并入 x,y,z，实际: {cols}"
    );
}

/// 引号内 INHERITS 不算（列默认值文本）——提取器引号感知的集成锚。
#[tokio::test]
async fn inherits_in_string_literal_ignored() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router.execute("CREATE TABLE p (q INTEGER)").await.expect("p");
    router
        .execute("CREATE TABLE c (a TEXT DEFAULT 'INHERITS (ghost)') INHERITS (p)")
        .await
        .expect("create child");
    let out = router.execute("SELECT * FROM c").await.expect("scan");
    let cols = columns_of(&out).join(",").to_lowercase();
    assert!(cols.contains("q"), "真 INHERITS 仍生效: {cols}");
    assert!(!cols.contains("ghost"), "引号内 INHERITS 不并入: {cols}");
}
