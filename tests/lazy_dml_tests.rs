// P3（lazy DML）回归：lazy 表（plan36 磁盘驻留形态）上的 DELETE/UPDATE
// 不再 fail-closed 拒绝——行集经 PaxBackend::lazy_scan_all_rows 三源合并枚举
// （磁盘 stable + delta 尾块 + bitcask 热区），逐行复核 + 逐键点操作。
//
// 此前（P2x）：lazy 表 DELETE/UPDATE 直接报错——scan/do_scan 只见 delta 表，
// 磁盘驻留行静默漏删/漏改，宁可拒绝不可静默错。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use std::sync::Arc;

async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    let sql_owned = sql.to_string();
    scope_principal(Some(Principal::super_admin("lazy-dml")), async move {
        router.execute_rows(&sql_owned).await
    })
    .await
    .expect(sql)
}

#[tokio::test]
async fn lazy_delete_updates_disk_resident_rows() {
    let dir = tempfile::tempdir().expect("dir");
    // 阶段 1：eager 库建表插 4 行并落盘
    {
        let db = PksDb::open_memory().expect("eager db");
        let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
        for s in [
            "CREATE TABLE ld_tab(pk INTEGER PRIMARY KEY, v INTEGER)",
            "INSERT INTO ld_tab (pk, v) VALUES (1, 10)",
            "INSERT INTO ld_tab (pk, v) VALUES (2, 20)",
            "INSERT INTO ld_tab (pk, v) VALUES (3, 30)",
            "INSERT INTO ld_tab (pk, v) VALUES (4, 40)",
        ] {
            run(&router, s).await;
        }
        // 落盘到 dir
        db.storage()
            .as_any()
            .downcast_ref::<pks_db::storage::PaxBackend>()
            .expect("PaxBackend")
            .save(dir.path())
            .expect("save");
        // engine 恢复（load_entity_graph）只读 schemas/entity_graph.json 整图快照，
        // PaxBackend::save 只写 per-table json——测试侧补写快照（引擎层既有缺口：
        // save 不写整图快照，open 后 engine 侧 entity_graph 空，DF catalog 查不到表）
        let entities: Vec<serde_json::Value> = db
            .entity_graph_handle()
            .iter()
            .map(|e| serde_json::to_value(e.value()).unwrap())
            .collect();
        std::fs::write(
            dir.path().join("schemas").join("entity_graph.json"),
            serde_json::json!({"entities": entities}).to_string(),
        )
        .expect("write entity_graph.json");
    }

    // 阶段 2：lazy 重开（磁盘行进 LazyPaxSource）
    let db = Arc::new(PksDb::open_path_lazy(dir.path()).expect("lazy db"));
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::clone(&db));

    // 前置：lazy 读得到全部 4 行（磁盘驻留）
    let rows = run(&router, "SELECT pk FROM ld_tab ORDER BY pk").await;
    assert_eq!(rows.len(), 4, "lazy 读应见 4 行磁盘驻留数据");

    // DELETE 磁盘驻留行（此前 fail-closed 拒绝）
    run(&router, "DELETE FROM ld_tab WHERE v >= 30").await;
    let rows = run(&router, "SELECT pk FROM ld_tab ORDER BY pk").await;
    assert_eq!(
        rows.iter().filter_map(|r| r["pk"].as_i64()).collect::<Vec<_>>(),
        vec![1, 2],
        "v>=30 的两行（pk=3,4）应被删"
    );

    // UPDATE 磁盘驻留行（此前 fail-closed 拒绝）
    run(&router, "UPDATE ld_tab SET v = v + 5 WHERE pk = 1").await;
    let rows = run(&router, "SELECT v FROM ld_tab WHERE pk = 1").await;
    assert_eq!(rows[0]["v"], serde_json::json!(15), "v 应从 10 更新为 15");
}

#[tokio::test]
async fn lazy_delete_all_rows_no_where_filter() {
    let dir = tempfile::tempdir().expect("dir");
    {
        let db = PksDb::open_memory().expect("eager db");
        let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
        for s in [
            "CREATE TABLE ld_tab2(pk INTEGER PRIMARY KEY, v INTEGER)",
            "INSERT INTO ld_tab2 (pk, v) VALUES (1, 10)",
            "INSERT INTO ld_tab2 (pk, v) VALUES (2, 20)",
        ] {
            run(&router, s).await;
        }
        db.storage()
            .as_any()
            .downcast_ref::<pks_db::storage::PaxBackend>()
            .expect("PaxBackend")
            .save(dir.path())
            .expect("save");
        // engine 恢复（load_entity_graph）只读 schemas/entity_graph.json 整图快照，
        // PaxBackend::save 只写 per-table json——测试侧补写快照（引擎层既有缺口：
        // save 不写整图快照，open 后 engine 侧 entity_graph 空，DF catalog 查不到表）
        let entities: Vec<serde_json::Value> = db
            .entity_graph_handle()
            .iter()
            .map(|e| serde_json::to_value(e.value()).unwrap())
            .collect();
        std::fs::write(
            dir.path().join("schemas").join("entity_graph.json"),
            serde_json::json!({"entities": entities}).to_string(),
        )
        .expect("write entity_graph.json");
    }

    let db = Arc::new(PksDb::open_path_lazy(dir.path()).expect("lazy db"));
    let router = pks_db::datafusion::PksSqlRouter::new(db);

    // DELETE 带恒真谓词（全删语义）
    run(&router, "DELETE FROM ld_tab2 WHERE v > 0").await;
    let rows = run(&router, "SELECT pk FROM ld_tab2").await;
    assert!(rows.is_empty(), "v>0 恒真应删光全部行，实际剩 {rows:?}");
}

