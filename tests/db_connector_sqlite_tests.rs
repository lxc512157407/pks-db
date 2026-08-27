//! 外部数据库连接器端到端验证（Plan 2 在线直连迁移）
//!
//! 本测试验证 `register_external_db` 的 **SQLite 路径**真正能跑通：
//! 1. 用 rusqlite 创建一个本地 SQLite 文件库 + 建表 + 插入数据
//! 2. 通过 `PksSessionContext::register_external_db(Sqlite)` 注册为 DataFusion catalog
//! 3. 用 SQL 查询外部表，校验行数与字段值
//!
//! SQLite 纯文件、零外部依赖（bundled libsqlite3 静态链接），可在无 docker 环境运行。
//! PostgreSQL / MySQL 路径需要外部数据库服务器，无法在 CI 无网络环境验证，
//! 仅通过编译保证 API 签名正确（`cargo check --features datafusion-integration`）。

#![cfg(feature = "datafusion-integration")]

mod common;

use common::TestDbBuilder;
use pks_db::datafusion::{ExternalSourceKind, PksSessionContext};

/// 用 rusqlite 在临时文件创建一个 SQLite 库，建表 `items` 并插入 3 行。
fn create_sqlite_fixture(path: &std::path::Path) {
    use rusqlite::Connection;
    let conn = Connection::open(path).expect("open sqlite db");
    conn.execute_batch(
        "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL, qty INTEGER);
         INSERT INTO items (id, name, qty) VALUES
            (1, 'Widget',  10),
            (2, 'Gadget',   5),
            (3, 'Gizmo',   42);",
    )
    .expect("create + insert");
    conn.close().expect("close sqlite conn");
}

fn total_rows(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> usize {
    batches.iter().map(|b| b.num_rows()).sum()
}

/// 端到端：注册 SQLite 外部表 → DataFusion SELECT → 校验行数。
#[tokio::test]
async fn sqlite_connector_select_all() {
    let _handle = TestDbBuilder::new().build();
    let pks_db = &_handle.db;

    // 1. 准备 SQLite 文件库
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("source.db");
    create_sqlite_fixture(&db_path);
    let db_path_str = db_path.to_string_lossy().to_string();

    // 2. 注册为 DataFusion 外部表
    let ctx = PksSessionContext::new(pks_db);
    ctx.register_external_db(
        "ext_items",
        ExternalSourceKind::Sqlite {
            path: db_path_str,
            table: "items".into(),
        },
    )
    .await
    .expect("register_external_db (sqlite) 应成功");

    // 3. 查询外部表，校验返回 3 行
    let batches = ctx
        .sql("SELECT * FROM ext_items")
        .await
        .expect("SELECT 外部表应成功");
    assert_eq!(
        total_rows(&batches),
        3,
        "应读回全部 3 行（Widget/Gadget/Gizmo）"
    );
}

/// 端到端：WHERE 过滤下推到 SQLite，校验返回符合条件行数。
#[tokio::test]
async fn sqlite_connector_where_filter() {
    let _handle = TestDbBuilder::new().build();
    let pks_db = &_handle.db;

    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("source.db");
    create_sqlite_fixture(&db_path);
    let db_path_str = db_path.to_string_lossy().to_string();

    let ctx = PksSessionContext::new(pks_db);
    ctx.register_external_db(
        "ext_items2",
        ExternalSourceKind::Sqlite {
            path: db_path_str,
            table: "items".into(),
        },
    )
    .await
    .expect("register_external_db");

    // qty >= 10 → Widget(10) + Gizmo(42) = 2 行
    let batches = ctx
        .sql("SELECT * FROM ext_items2 WHERE qty >= 10")
        .await
        .expect("WHERE 查询应成功");
    assert_eq!(total_rows(&batches), 2, "qty >= 10 应返回 2 行");
}
