//! pks-mywire 服务入口：MySQL wire 协议端点（三生态矩阵补全项）。
//!
//! 用法：
//!   cargo run --bin pks-mywire                     # 127.0.0.1:7306 内存态
//!   cargo run --bin pks-mywire -- 127.0.0.1:3307   # 指定地址
//!
//! 环境变量：
//!   PKS_SERVER_API_KEY  认证口令（与 HTTP/pgwire 同一凭证面；未设 → 拒绝所有登录）
//!   PKS_DATA_DIR        持久化目录（未设 → 内存态）
//!   PKS_MYWIRE_TLS_CERT / PKS_MYWIRE_TLS_KEY
//!                       TLS 证书/私钥 PEM 路径（BATCH-107；需 `tls` feature，
//!                       两者必须同时设置——客户端 SSLRequest 走加密通道）

use std::sync::Arc;

use pks_engine::PksDb;
use pks_mywire::serve::{serve, MyWireConfig, MyWireTlsMaterial};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let addr = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:7306".to_string());

    let api_key = std::env::var("PKS_SERVER_API_KEY").ok().map(Arc::from);
    let data_dir = std::env::var("PKS_DATA_DIR").ok();

    // BATCH-107：TLS 材料（env 成对提供；只给一个 = 配置错误直接退出）。
    let tls = match (
        std::env::var("PKS_MYWIRE_TLS_CERT").ok(),
        std::env::var("PKS_MYWIRE_TLS_KEY").ok(),
    ) {
        (Some(cert_pem), Some(key_pem)) => Some(MyWireTlsMaterial { cert_pem, key_pem }),
        (None, None) => None,
        _ => {
            eprintln!("PKS_MYWIRE_TLS_CERT 与 PKS_MYWIRE_TLS_KEY 必须同时设置");
            std::process::exit(1);
        }
    };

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

    eprintln!(
        "pks-mywire (MySQL wire protocol) listening on {addr}  (api_key={})",
        api_key.is_some()
    );
    serve(
        Arc::new(db),
        MyWireConfig {
            addr,
            api_key,
            tls,
            ..Default::default()
        },
    )
    .await
}
