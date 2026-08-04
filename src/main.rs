//! PKS-DB CLI 入口 — 支持 MCP stdio、MCP HTTP、演示三种运行模式
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

fn main() {
    tracing_subscriber::fmt::init();
    let args: Vec<String> = std::env::args().collect();

    if run_mcp_mode(&args) {
        return;
    }
    #[cfg(feature = "http-server")]
    {
        if run_server_mode(&args) {
            return;
        }
    }
    run_demo();
}

/// MCP stdio 模式：启动 JSON-RPC over stdio
// A-81 S-1 fix: 移除 expect，改用错误日志 + 退出，避免进程崩溃 trace 不友好。
fn run_mcp_mode(args: &[String]) -> bool {
    if !args.iter().any(|a| a == "--dsqp") {
        return false;
    }
    eprintln!(
        "PKS-DB v{} — MCP Server (stdio, protocol 2025-11-25)",
        pks_db::PKS_DB_VERSION
    );
    let db = PksDb::open_memory().unwrap_or_else(|e| {
        tracing::error!(error = %e, "A-81 S-1: MCP stdio 模式打开数据库失败");
        eprintln!("致命错误: 打开数据库失败: {}", e);
        std::process::exit(1);
    });
    let server = pks_db::mcp::McpServer::new(db);
    server.serve();
    true
}

/// HTTP 服务器模式：启动 HTTP Server（三足鼎立架构）
///
/// 架构说明：
/// - POST /mcp  → AI Agent (MCP协议)
/// - POST /dsqp → 机器/微服务 (DSQP直通)
/// - POST /sql  → 人类/BI工具 (SQL分析)
/// 三者共享统一的内核执行器和缓存
///
/// 持久化：通过 `--data-dir <path>` 或环境变量 `PKS_DATA_DIR` 指定数据目录。
/// 未指定时使用内存模式（进程退出后数据丢失）。
// A-81 S-1 fix: 移除 expect，改用错误日志 + 退出。
#[cfg(feature = "http-server")]
fn run_server_mode(args: &[String]) -> bool {
    let http_arg = match args.iter().find(|a| a.starts_with("--server")) {
        Some(a) => a,
        None => return false,
    };
    let env_addr = std::env::var("PKS_SERVER_HOST").ok();
    let addr_str = parse_http_addr(http_arg, args)
        .or(env_addr.as_deref())
        .unwrap_or("127.0.0.1:3000");
    let addr: std::net::SocketAddr = addr_str.parse().unwrap_or_else(|e| {
        tracing::error!(error = %e, addr = addr_str, "A-81 S-1: 无效的 --server 地址");
        eprintln!("致命错误: 无效的 --server 地址 '{}': {}", addr_str, e);
        std::process::exit(1);
    });

    // 解析 --data-dir 参数或 PKS_DATA_DIR 环境变量
    let data_dir = parse_data_dir(args).or_else(|| std::env::var("PKS_DATA_DIR").ok());
    let db = match &data_dir {
        Some(dir_str) if !dir_str.is_empty() => {
            let path = std::path::Path::new(dir_str);
            eprintln!("  数据持久化目录: {}", path.display());
            if let Err(e) = std::fs::create_dir_all(path) {
                eprintln!("致命错误: 无法创建数据目录 '{}': {}", path.display(), e);
                std::process::exit(1);
            }
            PksDb::open_path(path).unwrap_or_else(|e| {
                tracing::error!(error = %e, "A-81 S-1: HTTP 持久化模式打开数据库失败");
                eprintln!("致命错误: 打开持久化数据库失败: {}", e);
                std::process::exit(1);
            })
        }
        _ => {
            eprintln!("  WARNING: 未指定 --data-dir，使用内存模式（数据不落盘）");
            PksDb::open_memory().unwrap_or_else(|e| {
                tracing::error!(error = %e, "A-81 S-1: HTTP 内存模式打开数据库失败");
                eprintln!("致命错误: 打开数据库失败: {}", e);
                std::process::exit(1);
            })
        }
    };
    let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| {
        tracing::error!(error = %e, "A-81 S-1: 创建 tokio runtime 失败");
        eprintln!("致命错误: 创建 tokio runtime 失败: {}", e);
        std::process::exit(1);
    });
    rt.block_on(async move {
        #[cfg(feature = "distributed")]
        {
            if db.is_distributed() {
                if let Some(dist_rt) = db.distributed() {
                    // 启动后台任务（heartbeat + election tick + snapshot compaction）
                    // 内部 spawn 专用 std::thread，立即返回，不阻塞 tokio runtime
                    dist_rt.start_background_tasks();

                    // 多节点模式：启动 Raft gRPC 服务端（接收 AppendEntries/RequestVote）
                    // 单节点模式跳过（无 peer 需要通信）
                    if !dist_rt.config().replication.is_single_node() {
                        dist_rt.start_raft_server();
                    }
                }
            }
        }
        pks_db::mcp::http::serve_http(db, addr)
            .await
            .unwrap_or_else(|e| {
                tracing::error!(error = %e, "A-81 S-1: HTTP server 致命错误");
                eprintln!("致命错误: HTTP server 启动失败: {}", e);
                std::process::exit(1);
            });
    });
    true
}

/// 解析 --server 的地址参数
#[cfg(feature = "http-server")]
fn parse_http_addr<'a>(http_arg: &'a str, args: &'a [String]) -> Option<&'a str> {
    if http_arg.contains('=') {
        http_arg.splitn(2, '=').nth(1)
    } else {
        args.iter()
            .position(|a| a == http_arg)
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_str())
    }
}

/// 解析 --data-dir 参数（支持 --data-dir=path 和 --data-dir path 两种形式）
#[cfg(feature = "http-server")]
fn parse_data_dir(args: &[String]) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        if let Some(v) = a.strip_prefix("--data-dir=") {
            return Some(v.to_string());
        }
        if a == "--data-dir" {
            return args.get(i + 1).cloned();
        }
    }
    None
}

/// 演示模式：创建表、插入数据、查询
// A-81 S-1 fix: 移除 expect，改用错误日志 + 退出。
fn run_demo() {
    println!("PKS-DB v{}", pks_db::PKS_DB_VERSION);
    let db = PksDb::open_memory().unwrap_or_else(|e| {
        tracing::error!(error = %e, "A-81 S-1: 演示模式打开数据库失败");
        eprintln!("致命错误: 打开数据库失败: {}", e);
        std::process::exit(1);
    });

    create_demo_table(&db);
    insert_demo_data(&db);
    query_demo_data(&db);

    let stats = db.cache_stats();
    println!(
        "cache: {} entries, {} hits",
        stats.entries, stats.total_hits
    );
    println!("PKS-DB OK!");
}

/// 创建演示用的 users 表
// A-81 S-1 fix: 移除 expect。
fn create_demo_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap_or_else(|e| {
        tracing::error!(error = %e, "A-81 S-1: 创建演示表失败");
        eprintln!("致命错误: 创建演示表失败: {}", e);
        std::process::exit(1);
    });
}

/// 插入演示数据
// A-81 S-1 fix: 移除 expect。
fn insert_demo_data(db: &PksDb) {
    for (name, age) in [("Alice", 28), ("Bob", 35), ("Carol", 24)] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": name, "age": age}),
            ..Default::default()
        };
        db.execute(&req).unwrap_or_else(|e| {
            tracing::error!(error = %e, "A-81 S-1: 演示插入失败");
            eprintln!("致命错误: 演示插入失败: {}", e);
            std::process::exit(1);
        });
    }
}

/// 查询并打印演示数据
// A-81 S-1 fix: 移除 expect。
fn query_demo_data(db: &PksDb) {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let res = db.execute(&req).unwrap_or_else(|e| {
        tracing::error!(error = %e, "A-81 S-1: 演示查询失败");
        eprintln!("致命错误: 演示查询失败: {}", e);
        std::process::exit(1);
    });
    println!("users: {} rows", res.total.unwrap_or(0));
}
