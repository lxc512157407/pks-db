//! BATCH-111：**真实驱动**端到端（mysql_async = MySQL Connector 生态的 Rust 面）。
//!
//! 与 serve_tests 的手写裸协议客户端互补：真实驱动会检查服务端能力位
//! （CLIENT_SSL）、走 caching_sha2/native 协商、用 COM_STMT_PREPARE +
//! 二进制参数执行——这些是裸客户端不模拟的面。
//!
//! - 明文：连接 → DDL/DML → prepared（`?` 参数）→ 结果读回。
//! - TLS（`tls` feature）：客户端 ssl_opts → 服务端须已宣告 CLIENT_SSL
//!   （BATCH-111 修复：此前能力位缺 SSL，真实客户端拒绝升级）→ 加密通道内
//!   完成认证与查询。
//!
//! 运行：cargo test -p pks-mywire --test mywire_real_driver_tests [--features tls]

use std::sync::Arc;

use mysql_async::prelude::*;
use mysql_async::{Conn, OptsBuilder};
use pks_engine::PksDb;
use pks_mywire::serve::{serve_listener, MyWireConfig};
use tokio::net::TcpListener;

const API_KEY: &str = "mywire-driver-key";

async fn spawn_server(tls: bool) -> (String, u16) {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = MyWireConfig {
        addr: addr.to_string(),
        api_key: Some(Arc::from(API_KEY)),
        max_rows: 1000,
        max_connections: None,
        tls: if tls {
            Some(tls_material())
        } else {
            None
        },
    };
    let cfg: &'static MyWireConfig = Box::leak(Box::new(cfg));
    tokio::spawn(async move {
        if let Err(e) = serve_listener(db, cfg, listener).await {
            eprintln!("mywire real-driver test server exited: {e}");
        }
    });
    (addr.ip().to_string(), addr.port())
}

fn opts(host: &str, port: u16) -> OptsBuilder {
    OptsBuilder::default()
        .ip_or_hostname(host.to_string())
        .tcp_port(port)
        .user(Some("root"))
        .pass(Some(API_KEY))
}

#[cfg(feature = "tls")]
fn tls_material() -> pks_mywire::serve::MyWireTlsMaterial {
    use pks_mywire::serve::MyWireTlsMaterial;
    let dir = std::env::temp_dir();
    let cert = dir.join(format!("pks-mywire-drv-{}-cert.pem", std::process::id()));
    let key = dir.join(format!("pks-mywire-drv-{}-key.pem", std::process::id()));
    std::fs::write(&cert, CERT_PEM).unwrap();
    std::fs::write(&key, KEY_PEM).unwrap();
    MyWireTlsMaterial {
        cert_pem: cert.to_string_lossy().into_owned(),
        key_pem: key.to_string_lossy().into_owned(),
    }
}

#[cfg(not(feature = "tls"))]
fn tls_material() -> pks_mywire::serve::MyWireTlsMaterial {
    unreachable!("tls material only used with the tls feature")
}

/// 明文连接：DDL/DML + **真 prepared**（COM_STMT_PREPARE + `?` 二进制参数）。
#[tokio::test]
async fn mysql_async_prepared_statement_roundtrip() {
    let (host, port) = spawn_server(false).await;
    let mut conn = Conn::new(opts(&host, port)).await.expect("real driver connect");

    conn.query_drop("CREATE TABLE mw_t (id INT, name VARCHAR(64))")
        .await
        .expect("ddl");
    // 参数化写：驱动走 COM_STMT_PREPARE + COM_STMT_EXECUTE（二进制参数）
    conn.exec_drop("INSERT INTO mw_t (id, name) VALUES (?, ?)", (1, "alice"))
        .await
        .expect("prepared insert 1");
    conn.exec_drop("INSERT INTO mw_t (id, name) VALUES (?, ?)", (2, "bob"))
        .await
        .expect("prepared insert 2");

    // 参数化读
    let got: Option<i64> = conn
        .exec_first("SELECT id FROM mw_t WHERE id = ?", (2,))
        .await
        .expect("prepared select");
    assert_eq!(got, Some(2));

    let names: Vec<String> = conn
        .query("SELECT name FROM mw_t ORDER BY id")
        .await
        .expect("select names");
    assert_eq!(names, vec!["alice".to_string(), "bob".to_string()]);

    conn.disconnect().await.ok();
}

/// TLS：客户端要求加密（ssl_opts）→ 服务端能力位含 CLIENT_SSL → 握手成功。
/// BATCH-111 前服务端不宣告 SSL，真实客户端不会升级（这条测试即回归闸门）。
#[cfg(feature = "tls")]
#[tokio::test]
async fn mysql_async_tls_connect_and_query() {
    let (host, port) = spawn_server(true).await;
    let ssl = mysql_async::SslOpts::default()
        .with_danger_accept_invalid_certs(true)
        .with_danger_skip_domain_validation(true);
    let mut conn = Conn::new(opts(&host, port).ssl_opts(ssl))
        .await
        .expect("TLS connect");

    let v: Option<i64> = conn.query_first("SELECT 1").await.expect("query over TLS");
    assert_eq!(v, Some(1));
    conn.disconnect().await.ok();
}

// 自签测试证书（CN=localhost，SAN localhost/127.0.0.1，100 年；openssl 生成）。
#[cfg(feature = "tls")]
const CERT_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBnDCCAUGgAwIBAgIUfuL91WUyn1EnWCfnJF/Ti6ngkCMwCgYIKoZIzj0EAwIw
FDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTAyMDIwMzgwMloYDzIxMjYwOTI2
MjAzODAyWjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjO
PQMBBwNCAATKvVT2EExkjD5uQoH84ZTo9b2BZHdEyyIkKVSWEX8GgjnAwSacUnLX
kx6wwoNjjLlZFAtpUgMl50WYPxGZSimJo28wbTAdBgNVHQ4EFgQUblHkibd27yJr
hovAXX2R+YQvHZkwHwYDVR0jBBgwFoAUblHkibd27yJrhovAXX2R+YQvHZkwDwYD
VR0TAQH/BAUwAwEB/zAaBgNVHREEEzARgglsb2NhbGhvc3SHBH8AAAEwCgYIKoZI
zj0EAwIDSQAwRgIhAMj74smJlSI4o5ir3yWrBwHtBv+9A0S4jrgR0tt+yiSgAiEA
i6DxqFL8x9c7g+KnagRZTn1CjLLuC2Dzc3aduHmYihE=
-----END CERTIFICATE-----
";
#[cfg(feature = "tls")]
const KEY_PEM: &str = "\
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgFs3CKBn3zXPzNXSG
QQJdwCafORmXIdRtb6LyXh05N5qhRANCAATKvVT2EExkjD5uQoH84ZTo9b2BZHdE
yyIkKVSWEX8GgjnAwSacUnLXkx6wwoNjjLlZFAtpUgMl50WYPxGZSimJ
-----END PRIVATE KEY-----
";

/// BATCH-121 交叉验证（DF 臂）：表达式投影强制落 DF 原路——列定义按
/// Arrow 类型声明 LONGLONG，行值按声明类型定长编码。修复前此臂
/// 声明 LONGLONG + lenenc 值区，真实驱动 "buf doesn't have enough data"
/// （BATCH-111 测试只覆盖快路径 VAR_STRING 臂，测不出该错位）。
#[tokio::test]
async fn mysql_async_df_arm_prepared_binary_typing() {
    let (host, port) = spawn_server(false).await;
    let mut conn = Conn::new(opts(&host, port)).await.expect("connect");
    conn.query_drop("CREATE TABLE mw_p (id INT, name VARCHAR(64))").await.expect("ddl");
    conn.exec_drop("INSERT INTO mw_p (id, name) VALUES (?, ?)", (1, "alice")).await.expect("ins1");
    conn.exec_drop("INSERT INTO mw_p (id, name) VALUES (?, ?)", (2, "bob")).await.expect("ins2");
    // 表达式投影（id + 0）→ simple_projection_names 返 None → 落 DF 原路
    let v: Option<i64> = conn
        .exec_first("SELECT id + 0 FROM mw_p WHERE id = ?", (2,))
        .await
        .expect("df-arm prepared select");
    assert_eq!(v, Some(2));
    // 快路径臂回归（裸列投影）：同样走类型化二进制行
    let v2: Option<i64> = conn
        .exec_first("SELECT id FROM mw_p WHERE id = ?", (1,))
        .await
        .expect("fast-path prepared select");
    assert_eq!(v2, Some(1));
    conn.disconnect().await.ok();
}
