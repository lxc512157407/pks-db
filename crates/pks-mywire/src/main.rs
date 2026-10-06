//! pks-mywire 服务入口：MySQL wire 协议端点（三生态矩阵补全项）。
//!
//! 用法：
//!   cargo run --bin pks-mywire                     # 127.0.0.1:7306 内存态
//!   cargo run --bin pks-mywire -- 127.0.0.1:3307   # 指定地址
//!
//! 环境变量：
//!   PKS_SERVER_API_KEY  认证口令（与 HTTP/pgwire 同一凭证面；未设 → 拒绝所有登录）
//!   PKS_DATA_DIR        持久化目录（未设 → 内存态）

use std::sync::Arc;

use pks_engine::PksDb;
use pks_mywire::serve::{serve, MyWireConfig};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let addr = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:7306".to_string());

    let api_key = std::env::var("PKS_SERVER_API_KEY").ok().map(Arc::from);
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

    eprintln!(
        "pks-mywire (MySQL wire protocol) listening on {addr}  (api_key={})",
        api_key.is_some()
    );
    serve(
        Arc::new(db),
        MyWireConfig {
            addr,
            api_key,
            ..Default::default()
        },
    )
    .await
}
