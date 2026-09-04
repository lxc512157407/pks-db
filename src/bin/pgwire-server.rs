//! PKS-DB PG Wire 协议服务器（独立二进制，供 SQLancer / psql / JDBC 对打）。
//!
//! 用法：
//!   cargo run --bin pks-pgwire-server --features pg-wire
//!   PKS_SERVER_API_KEY=secret cargo run --bin pks-pgwire-server --features pg-wire -- --port 5432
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

    let cfg = PgWireConfig {
        api_key: api_key.map(Arc::from),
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
