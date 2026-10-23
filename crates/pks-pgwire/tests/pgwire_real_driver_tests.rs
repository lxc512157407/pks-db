#![cfg(feature = "pg-wire")]
//! BATCH-111：**真实驱动**端到端（tokio-postgres 0.7 = libpq/psql 生态的 Rust 面）。
//!
//! 与 tests/pgwire_scram_tests.rs 的手写裸协议客户端互补：裸协议客户端验证
//! 字节级正确性；真实驱动验证"生态里现成的客户端"开箱能连——包括驱动在
//! 握手里的各种隐性要求（参数协商、认证流程、类型推断、扩展协议使用习惯）。
//!
//! - cleartext 模式：直连 + 简单查询 + 参数化（extended 协议）往返。
//! - SCRAM 模式：tokio-postgres 的 SCRAM-SHA-256 客户端实现（rust-postgres
//!   自带，非本仓代码）与服务端互操作。
//!
//! 运行：cargo test -p pks-pgwire --features pg-wire --test pgwire_real_driver_tests -- --test-threads=1

use std::sync::Arc;

use pks_engine::PksDb;
use pks_pgwire::serve::{serve_listener, PgWireAuthMode, PgWireConfig};
use tokio::net::TcpListener;

const API_KEY: &str = "real-driver-key";

async fn spawn_server(auth_mode: PgWireAuthMode) -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: Some(Arc::from(API_KEY)),
        auth_mode,
        ..Default::default()
    };
    // serve_listener 收 &PgWireConfig；spawn 需要 'static → Box::leak（测试进程常驻）。
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        if let Err(e) = serve_listener(db, cfg, listener).await {
            eprintln!("pgwire real-driver test server exited: {e}");
        }
    });
    addr
}

fn conn_uri(addr: &str, password: &str) -> String {
    format!("postgres://test:{password}@{addr}/test")
}

/// cleartext 认证 + 简单查询 + extended 协议参数化往返。
#[tokio::test]
async fn tokio_postgres_cleartext_query_and_prepared() {
    let addr = spawn_server(PgWireAuthMode::Cleartext).await;
    let (client, connection) = tokio_postgres::connect(&conn_uri(&addr, API_KEY), tokio_postgres::NoTls)
        .await
        .expect("real driver connect");
    let conn = tokio::spawn(connection);

    // 简单查询：DDL + DML + 读回
    client.simple_query("CREATE TABLE rd_t (id INT, name TEXT)").await.expect("ddl");
    client
        .simple_query("INSERT INTO rd_t VALUES (1, 'alice'), (2, 'bob')")
        .await
        .expect("insert");
    let rows = client
        .query("SELECT id, name FROM rd_t ORDER BY id", &[])
        .await
        .expect("select");
    assert_eq!(rows.len(), 2, "rows: {rows:?}");
    // BATCH-111 定性：服务端 `CREATE TABLE ... (id INT)` 经引擎类型提升后
    // Arrow/RowDescription 宣告 INT8——客户端取值类型须与宣告一致（i64），
    // 这是驱动的强类型契约（tokio-postgres 的 FromSql 是二进制解码）。
    assert_eq!(rows[0].columns()[0].type_(), &tokio_postgres::types::Type::INT8);
    assert_eq!(rows[0].columns()[1].type_(), &tokio_postgres::types::Type::TEXT);
    assert_eq!(rows[0].get::<_, i64>(0), 1);
    assert_eq!(rows[0].get::<_, &str>(1), "alice");
    assert_eq!(rows[1].get::<_, i64>(0), 2);
    assert_eq!(rows[1].get::<_, &str>(1), "bob");

    // extended 协议（Parse/Bind/Execute）：驱动自动走 prepared statement。
    // BATCH-111 前这里必失败——Bind 请求二进制结果，服务端硬编码文本编码，
    // 驱动按大端 i64 解析 "2" 直接 deserializing error。
    let row = client
        .query_one("SELECT id, name FROM rd_t WHERE id = $1", &[&2i64])
        .await
        .expect("prepared select");
    assert_eq!(row.get::<_, i64>(0), 2);
    assert_eq!(row.get::<_, &str>(1), "bob");

    // BATCH-113：字符串列参数化（对端无字面量提示）——真推断查实体列类型
    // 申报 TEXT，驱动绑 &str 通过。BATCH-111 的 INT8 缺省在此形态会被
    // 驱动拒（&str::accepts(INT8) == false）。
    let row = client
        .query_one("SELECT id FROM rd_t WHERE name = $1", &[&"bob"])
        .await
        .expect("prepared select by string column");
    assert_eq!(row.get::<_, i64>(0), 2);

    drop(client);
    let _ = conn.await;
}

/// tokio-postgres 自带的 SCRAM-SHA-256 客户端与服务端互操作（非本仓实现）。
#[tokio::test]
async fn tokio_postgres_scram_interop() {
    let addr = spawn_server(PgWireAuthMode::ScramSha256).await;
    let (client, connection) = tokio_postgres::connect(&conn_uri(&addr, API_KEY), tokio_postgres::NoTls)
        .await
        .expect("real driver SCRAM connect");
    let conn = tokio::spawn(connection);

    let row = client.query_one("SELECT 1::int8 AS v", &[]).await.expect("select 1");
    assert_eq!(row.get::<_, i64>(0), 1);

    // 错密码：驱动侧应得到认证错误
    let addr2 = spawn_server(PgWireAuthMode::ScramSha256).await;
    let result =
        tokio_postgres::connect(&conn_uri(&addr2, "wrong-password"), tokio_postgres::NoTls).await;
    let err = match result {
        Err(e) => e,
        Ok((client, connection)) => {
            // 部分驱动握手懒完成——发起一条查询逼出认证错误
            let err = client
                .query_one("SELECT 1", &[])
                .await
                .expect_err("wrong password must fail");
            drop(client);
            let _ = connection.await;
            err
        }
    };
    // 错误面：tokio-postgres 的 Display 只给 "db error"，真凭证是
    // as_db_error() 的 SQLSTATE——认证失败应为 28P01（invalid_password）。
    let lower = err.to_string().to_lowercase();
    let auth_sqlstate = err
        .as_db_error()
        .map(|d| d.code().code().to_string())
        .unwrap_or_default();
    assert!(
        auth_sqlstate.starts_with("28")
            || lower.contains("password")
            || lower.contains("auth")
            || lower.contains("invalid"),
        "error should be an auth failure: sqlstate={auth_sqlstate} display={err}"
    );

    drop(client);
    let _ = conn.await;
}

// ==================== BATCH-133：多用户凭证（多 PG user → 各自口令）====================

/// 多用户服务端：alice/bob 各有独立口令，角色绑定（空角色 → RBAC 只读面）。
async fn spawn_server_with_users() -> String {
    use pks_pgwire::serve::PgWireUser;
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = PgWireConfig {
        api_key: None,
        auth_mode: PgWireAuthMode::Cleartext,
        users: Some(Arc::new(vec![
            PgWireUser {
                username: "alice".to_string(),
                password: "alice-secret".to_string(),
                roles: vec![],
                tenant_id: None,
            },
            PgWireUser {
                username: "bob".to_string(),
                password: "bob-secret".to_string(),
                roles: vec![],
                tenant_id: None,
            },
        ])),
        ..Default::default()
    };
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        if let Err(e) = serve_listener(db, cfg, listener).await {
            eprintln!("multi-user test server exited: {e}");
        }
    });
    addr
}

/// 多用户：各自口令独立生效；错口令/未知用户被拒（真实驱动）。
#[tokio::test]
async fn multi_user_credentials_are_isolated() {
    let addr = spawn_server_with_users().await;

    // alice 正确口令
    let uri = format!("postgres://alice:alice-secret@{addr}/test");
    let (client, connection) = tokio_postgres::connect(&uri, tokio_postgres::NoTls)
        .await
        .expect("alice 应能登录");
    let conn = tokio::spawn(connection);
    let row = client.query_one("SELECT 1::int8 AS v", &[]).await.expect("query");
    assert_eq!(row.get::<_, i64>(0), 1);
    drop(client);
    let _ = conn.await;

    // bob 用 alice 的口令 → 拒绝（凭证按用户名隔离）
    let uri = format!("postgres://bob:alice-secret@{addr}/test");
    let r = tokio_postgres::connect(&uri, tokio_postgres::NoTls).await;
    assert!(r.is_err(), "bob 不得用 alice 的口令登录");

    // 未知用户 → 拒绝
    let uri = format!("postgres://carol:alice-secret@{addr}/test");
    let r = tokio_postgres::connect(&uri, tokio_postgres::NoTls).await;
    assert!(r.is_err(), "未知用户必须被拒");
}
