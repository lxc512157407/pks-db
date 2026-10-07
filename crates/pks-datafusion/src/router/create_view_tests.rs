//! create_view_tests — CREATE VIEW 持久化（审计缺口 #10，2026-09-29 补齐）。
//!
//! 覆盖：
//! - 会话内 CREATE VIEW 立即可查、DROP VIEW 后不可查；
//! - 跨重启持久化：落 views.json 的视图定义在 reopen 后由
//!   `PksSessionContext::ensure_views_registered` 重注册进 DF catalog，可查。

#![cfg(test)]
use super::*;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 从 RouteResult 取返回行数（兼容 DataFusion / Dsqp 两种结果形态）。
fn row_count(r: &RouteResult) -> usize {
    match r {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|x| x.num_rows()).sum()
        }
        RouteResult::Dsqp(resp) => resp.data.len(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

fn tmp_db_dir() -> std::path::PathBuf {
    let mut dir = std::env::temp_dir();
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    dir.push(format!("pks_view_test_{}", n));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[tokio::test]
async fn create_view_query_then_drop() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE t_v (a INTEGER, b INTEGER)")
        .await
        .expect("create table");
    let mut v = HashMap::new();
    v.insert("a".to_string(), json!(11));
    v.insert("b".to_string(), json!(2));
    db.storage().insert("t_v", 11, v).expect("insert");

    // CREATE VIEW 立即可查
    router
        .execute("CREATE VIEW v_active AS SELECT a, b FROM t_v WHERE b > 1")
        .await
        .expect("create view");
    let r = router
        .execute("SELECT * FROM v_active")
        .await
        .expect("query view");
    assert_eq!(row_count(&r), 1, "视图应返回基表 1 行");

    // DROP VIEW 后不可查
    router.execute("DROP VIEW v_active").await.expect("drop view");
    let after = router.execute("SELECT * FROM v_active").await;
    assert!(after.is_err(), "DROP VIEW 后视图必须不可查");
}

#[tokio::test]
async fn create_view_persists_across_restart() {
    let dir = tmp_db_dir();
    // 首次会话：建表 + 写行 + 建视图（落 views.json）
    {
        let db = Arc::new(PksDb::open_path(&dir).expect("open_path #1"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        router
            .execute("CREATE TABLE t_p (a INTEGER, b INTEGER)")
            .await
            .expect("create table");
        let mut v = HashMap::new();
        v.insert("a".to_string(), json!(7));
        v.insert("b".to_string(), json!(3));
        db.storage().insert("t_p", 7, v).expect("insert");
        router
            .execute("CREATE VIEW v_p AS SELECT a FROM t_p")
            .await
            .expect("create view");
    }

    // 重启：重新打开同一目录，视图应从磁盘恢复并可查
    {
        let db = Arc::new(PksDb::open_path(&dir).expect("open_path #2 (reopen)"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        // 首次 execute 触发 ensure_views_registered，据 views 重注册 v_p
        let r = router.execute("SELECT * FROM v_p").await.expect("query view after restart");
        assert_eq!(row_count(&r), 1, "重启后视图应返回基表 1 行（持久化生效）");
    }

    // 清理
    let _ = std::fs::remove_dir_all(&dir);
}
