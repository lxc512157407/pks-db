//! alter_table_tests（自 router.rs 内联块外置，内容 1:1）。

#![cfg(test)]
use super::*;
use serde_json::json;
use std::collections::HashMap;

/// 建表 + 直写 1 行 (a=11, b=1)
async fn setup_with_row(router: &PksSqlRouter, db: &Arc<PksDb>, table: &str) {
    router
        .execute(&format!("CREATE TABLE {table} (a INTEGER, b INTEGER)"))
        .await
        .expect("create");
    let mut v = HashMap::new();
    v.insert("a".to_string(), json!(11));
    v.insert("b".to_string(), json!(1));
    db.storage().insert(table, 11, v).expect("insert");
}

#[tokio::test]
async fn alter_rename_table_basic() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_alt_a").await;

    // 先扫一次让 provider 落 catalog（stale 复现前提，同 drop_recreate 测试）
    router.execute("SELECT * FROM t_alt_a").await.expect("scan old");

    router
        .execute("ALTER TABLE t_alt_a RENAME TO t_alt_b")
        .await
        .expect("rename");

    // 新名可查且数据完整
    let result = router.execute("SELECT * FROM t_alt_b").await.expect("scan new");
    let rows = match &result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|x| x.num_rows()).sum::<usize>()
        }
        RouteResult::Dsqp(resp) => resp.data.len(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    assert_eq!(rows, 1, "rename 后数据必须完整（1 行）");

    // 旧名不可查
    let old = router.execute("SELECT * FROM t_alt_a").await;
    assert!(old.is_err(), "旧表名 rename 后必须不可查");
}

#[tokio::test]
async fn alter_rename_table_mysql_syntax() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_my_a").await;

    router
        .execute("RENAME TABLE t_my_a TO t_my_b")
        .await
        .expect("mysql rename");

    assert!(router.execute("SELECT * FROM t_my_b").await.is_ok());
    assert!(router.execute("SELECT * FROM t_my_a").await.is_err());
}

#[tokio::test]
async fn alter_rename_table_missing_fails() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    let r = router.execute("ALTER TABLE ghost TO nowhere").await;
    assert!(r.is_err(), "rename 不存在的表必须报错");
}

#[tokio::test]
async fn alter_rename_column() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_rc").await;

    router
        .execute("ALTER TABLE t_rc RENAME COLUMN a TO a2")
        .await
        .expect("rename column");

    // 新列名可查（WHERE 走新名），数据完整
    let result = router
        .execute("SELECT a2 FROM t_rc WHERE a2 = 11")
        .await
        .expect("scan new col");
    let rows = match &result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|x| x.num_rows()).sum::<usize>()
        }
        RouteResult::Dsqp(resp) => resp.data.len(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    assert_eq!(rows, 1, "rename column 后数据必须保留");
}

#[tokio::test]
async fn alter_rename_column_system_rejected() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_syscol").await;

    let r = router
        .execute("ALTER TABLE t_syscol RENAME COLUMN _pks_uid TO evil")
        .await;
    assert!(r.is_err(), "系统列 rename 必须被拒绝");
}

#[tokio::test]
async fn alter_add_column_old_rows_null() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_addcol").await;

    router
        .execute("ALTER TABLE t_addcol ADD COLUMN c INTEGER")
        .await
        .expect("add column");

    // 旧行新列 = Null；查询不炸
    let result = router
        .execute("SELECT a, c FROM t_addcol")
        .await
        .expect("scan after add");
    match &result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            assert!(!b.is_empty(), "应有结果 batch");
            assert_eq!(b[0].num_rows(), 1, "旧行保留");
        }
        RouteResult::Dsqp(resp) => {
            assert_eq!(resp.data.len(), 1, "旧行保留");
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

#[tokio::test]
async fn alter_add_column_duplicate_rejected() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_dup").await;

    let r = router
        .execute("ALTER TABLE t_dup ADD COLUMN a INTEGER")
        .await;
    assert!(r.is_err(), "重复列名必须被拒绝");
}

#[tokio::test]
async fn alter_drop_column_now_supported() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_with_row(&router, &db, "t_dropcol").await;

    router
        .execute("ALTER TABLE t_dropcol DROP COLUMN b")
        .await
        .expect("DROP COLUMN 现已支持（#4 第一期）");

    // 已删列不可查，剩余列可查且数据行保留
    assert!(
        router.execute("SELECT b FROM t_dropcol").await.is_err(),
        "已删列必须不可查"
    );
    let ok = router
        .execute("SELECT a FROM t_dropcol")
        .await
        .expect("select remaining col");
    let n = match &ok {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|x| x.num_rows()).sum::<usize>()
        }
        RouteResult::Dsqp(resp) => resp.data.len(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    assert_eq!(n, 1, "DROP COLUMN 后数据行必须保留");
}
