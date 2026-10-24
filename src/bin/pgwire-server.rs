//! PKS-DB PG Wire 协议服务器（独立二进制，供 SQLancer / psql / JDBC 对打）。
//!
//! 用法：
//!   cargo run --bin pks-pgwire-server --features pg-wire
//!   PKS_SERVER_API_KEY=secret cargo run --bin pks-pgwire-server --features pg-wire -- --port 5432
//! BATCH-107 生产面：
//!   --scram                     SCRAM-SHA-256 认证（libpq 默认优先；密码不上线）
//!   --tls-cert a.pem --tls-key b.pem   启用 TLS（需 --features pg-wire-tls）
//!
//! 默认监听 127.0.0.1:5433（避免与本地 PostgreSQL 冲突）。

use std::sync::Arc;

use pks_db::engine::PksDb;
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use tracing_subscriber::fmt;

#[cfg(feature = "pg-wire")]
#[tokio::main]
async fn main() {
    fmt::init();

    let args: Vec<String> = std::env::args().collect();
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(5433);

    let api_key = std::env::var("PKS_SERVER_API_KEY").ok();
    let data_dir = std::env::var("PKS_DATA_DIR").ok();

    let db = if let Some(dir) = data_dir {
        PksDb::open_path(std::path::Path::new(&dir)).unwrap_or_else(|e| {
            eprintln!("打开数据库失败 (data_dir={dir}): {e}");
            std::process::exit(1);
        })
    } else {
        PksDb::open_memory().unwrap_or_else(|e| {
            eprintln!("打开内存数据库失败: {e}");
            std::process::exit(1);
        })
    };

    let host = args
        .iter()
        .position(|a| a == "--host")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.as_str())
        .unwrap_or("0.0.0.0");

    let listener = tokio::net::TcpListener::bind(format!("{host}:{port}"))
        .await
        .unwrap_or_else(|e| {
            eprintln!("监听 {host}:{port} 失败: {e}");
            std::process::exit(1);
        });
    eprintln!("PKS-DB pgwire 服务器启动：{host}:{port}  (api_key={})", api_key.as_deref().unwrap_or("(无)"));

    // BATCH-107：--scram 开 SCRAM-SHA-256；--tls-cert/--tls-key 开 TLS。
    let auth_mode = if args.iter().any(|a| a == "--scram") {
        pks_db::pgwire::serve::PgWireAuthMode::ScramSha256
    } else {
        pks_db::pgwire::serve::PgWireAuthMode::Cleartext
    };
    let tls = args
        .iter()
        .position(|a| a == "--tls-cert")
        .zip(args.iter().position(|a| a == "--tls-key"))
        .and_then(|(ci, ki)| {
            Some(pks_db::pgwire::serve::PgWireTlsMaterial {
                cert_pem: args.get(ci + 1)?.clone(),
                key_pem: args.get(ki + 1)?.clone(),
                // BATCH-133/135：命令行未暴露客户端证书/CRL 参数——
                // 不要求客户端证书（v1 行为）、无 CRL（未覆盖即保守拒）。
                client_ca_pem: None,
                client_auth: pks_db::pgwire::serve::ClientCertAuth::None,
                client_crl_pem: None,
                crl_unknown_policy: pks_db::pgwire::serve::CrlUnknownPolicy::Deny,
            })
        });
    if args.iter().any(|a| a == "--scram") {
        eprintln!("认证模式：SCRAM-SHA-256");
    }
    if tls.is_some() {
        eprintln!("TLS：已启用（SSLRequest 升级）");
    } else {
        eprintln!("TLS：未启用（明文连接；生产部署请 --tls-cert/--tls-key + --features pg-wire-tls）");
    }
    let cfg = PgWireConfig {
        api_key: api_key.map(Arc::from),
        auth_mode,
        tls,
        ..Default::default()
    };
    let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));

    // serve_listener 是 forever loop（accept + handle），不会返回
    serve_listener(Arc::new(db), cfg, listener).await;
}

#[cfg(not(feature = "pg-wire"))]
fn main() {
    eprintln!("错误：pks-pgwire-server 需要 --features pg-wire");
    std::process::exit(1);
}
