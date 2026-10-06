//! pks-mywire 服务入口（一期）：文本协议 + mysql_native_password 脚手架。
//! 用法：`cargo run --bin pks-mywire -- 127.0.0.1:3306`

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:3306".to_string());
    eprintln!("pks-mywire (scaffold) listening on {addr}");
    pks_mywire::serve::serve(&addr).await
}
