//! PKS-DB RESP 协议服务器（独立二进制，plan43 P2：redis-cli/py-redis/Jedis 对打入口）。
//!
//! 用法：
//!   cargo run --bin pks-resp-server
//!   cargo run --bin pks-resp-server -- --port 6379
//!
//! 默认监听 127.0.0.1:7639（Redis 6379 加 1300 偏移，避免与本地 Redis 冲突）。
//! 默认内存模式（ephemeral，plan42：µs 级启动，关闭即丢）；
//! PKS_DATA_DIR 指定时走持久化（open_path）。

use std::sync::Arc;

use pks_db::resp::RespServer;
use tracing_subscriber::fmt;

fn main() {
    // worker 数：默认按核数（available_parallelism），PKS_RESP_WORKERS 可覆盖。
    // v7i 实测 worker 数直接决定协议面吞吐上限（8C8T 机器 4→8 worker：
    // PING +41~47% / GET +40~45% / SET@50 +51%）；嵌入装配时跟随父 runtime，
    // 需按宿主核数显式配置（plan43 P2 装配清单）。
    let workers: usize = std::env::var("PKS_RESP_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        });
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(workers));
}

async fn run(workers: usize) {
    fmt::init();

    let args: Vec<String> = std::env::args().collect();
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(7639);

    let host = args
        .iter()
        .position(|a| a == "--host")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());

    let addr = format!("{host}:{port}");

    // A.18 认证装配：PKS_RESP_AUTH 设置即启用共享口令（requirepass 语义）——
    // 未认证连接仅 AUTH/QUIT 可用。ephemeral/persistent 两模式通用。
    let auth_token = std::env::var("PKS_RESP_AUTH").ok().filter(|s| !s.is_empty());

    // BATCH-108：maxmemory 启动配置（PKS_RESP_MAXMEMORY=100mb；0/未设 = 不限制）。
    // 运行期可 CONFIG SET maxmemory 覆盖。
    let maxmemory = match std::env::var("PKS_RESP_MAXMEMORY") {
        Ok(v) if !v.trim().is_empty() => pks_db::resp::parse_maxmemory(&v).unwrap_or_else(|| {
            eprintln!("PKS_RESP_MAXMEMORY 非法（示例 100mb / 1gb / 0）: {v}");
            std::process::exit(1);
        }),
        _ => 0,
    };
    let maxmemory_policy = std::env::var("PKS_RESP_MAXMEMORY_POLICY")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "noeviction".to_string());

            // P2 挂载：默认 ephemeral；PKS_DATA_DIR 走持久化引擎（PAX 列存形态）
            // 注：PksDb::open_path 持久化路径与 RESP 单库语义的 flush 交互在 P4 评估，
            // P2 冒烟先开放（写穿透 bitcask region，重启恢复走 engine 既有语义）。
            match std::env::var("PKS_RESP_EPHEMERAL") {
                Ok(v) if v == "0" => {
                    // 持久化模式：data_dir 必填
                    let dir = std::env::var("PKS_DATA_DIR").unwrap_or_else(|_| {
                        eprintln!("PKS_RESP_EPHEMERAL=0 需要 PKS_DATA_DIR");
                        std::process::exit(1);
                    });
                    // plan56 L2.5：大 ZSet pax 物化落盘目录——默认随 data_dir
                    //（resp_pax 子目录）；PKS_RESP_PAX_DIR 显式设置时尊重之。
                    // 经 lib 线程安全装配面注入（env::set_var 在 Rust 2024 是
                    // unsafe，多线程 runtime 下不可用）。
                    let pax_dir = std::env::var_os("PKS_RESP_PAX_DIR")
                        .filter(|s| !s.is_empty())
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(|| std::path::Path::new(&dir).join("resp_pax"));
                    *pks_db::resp::structures::PAX_DIR_OVERRIDE.write() = Some(pax_dir);
            // codec_engine_open 曾是持久化模式入口（lib.rs 旧 WIP 已回滚移除）；
            // P2 持久化模式直接用 PksEngine::open（bitcask 目录型打开）
            let engine = pks_bitcask::bitcask::engine::PksEngine::open(
                std::path::Path::new(&dir).join("resp.data").as_path(),
            )
            .unwrap_or_else(|e| {
                eprintln!("打开持久化引擎失败 (dir={dir}): {e:?}");
                std::process::exit(1);
            });
            println!("RESP server (persistent) listening on {addr} (workers={workers}, auth={}, maxmemory={maxmemory})", auth_token.is_some());
            let cfg = pks_db::resp::RespConfig {
                addr,
                auth_token,
                maxmemory,
                maxmemory_policy,
            };
            RespServer::serve(Arc::new(engine), cfg)
                .await
                .unwrap_or_else(|e| {
                    eprintln!("RESP server 错误: {e}");
                    std::process::exit(1);
                });
        }
        _ => {
            println!("RESP server (ephemeral) listening on {addr} (workers={workers}, auth={}, maxmemory={maxmemory})", auth_token.is_some());
            // BATCH-108：ephemeral 也走带配置的 serve（maxmemory/policy 两模式
            // 同源）——空库 TTL 索引重建即刻返回，开销可忽略。
            let engine = pks_bitcask::bitcask::engine::PksEngine::open_ephemeral()
                .unwrap_or_else(|e| {
                    eprintln!("打开内存引擎失败: {e:?}");
                    std::process::exit(1);
                });
            let cfg = pks_db::resp::RespConfig {
                addr,
                auth_token,
                maxmemory,
                maxmemory_policy,
            };
            RespServer::serve(Arc::new(engine), cfg)
                .await
                .unwrap_or_else(|e| {
                    eprintln!("RESP server 错误: {e}");
                    std::process::exit(1);
                });
        }
    }
}
