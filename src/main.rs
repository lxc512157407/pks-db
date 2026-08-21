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
        if run_compute_node_mode(&args) {
            return;
        }
        if run_server_mode(&args) {
            return;
        }
    }
    run_demo();
}

/// DSQP stdio 模式：stdin 逐行原生 DSQP JSON → stdout 逐行结果
// A-81 S-1 fix: 移除 expect，改用错误日志 + 退出，避免进程崩溃 trace 不友好。
// 收割（plan24）：旧实现是完整 MCP 协议 stdio（JSON-RPC 信封），已删——MCP
// 协议端点走 /mcp/v2（rmcp）；--dsqp 语义 = 原生 DSQP 行协议（与 /dsqp 端点同款）。
fn run_mcp_mode(args: &[String]) -> bool {
    if !args.iter().any(|a| a == "--dsqp") {
        return false;
    }
    eprintln!(
        "PKS-DB v{} — DSQP Server (stdio, native DSQP JSON per line)",
        pks_db::PKS_DB_VERSION
    );
    let db = PksDb::open_memory().unwrap_or_else(|e| {
        tracing::error!(error = %e, "A-81 S-1: DSQP stdio 模式打开数据库失败");
        eprintln!("致命错误: 打开数据库失败: {}", e);
        std::process::exit(1);
    });
    let server = pks_db::mcp::McpServer::new(db);
    server.serve_stdio();
    true
}

/// Phase 3: 无状态计算节点模式（存算分离）
///
/// 触发：`--compute-node` 显式参数，或 pks.toml `[cluster].mode = "disaggregated"`
/// 且本节点未配置 --data-dir（无本地存储 = 计算节点角色）。
///
/// 流程：
/// 1. 从 --data-dir/pks.toml 读 [cluster] 配置
/// 2. 构造 GrpcNodeClient（转发 DML 到存储节点）+ ShardRouter
/// 3. PksDbBuilder::with_stateless_compute(rpc, router).build()
/// 4. compute_node.start()（增量重放预热缓存，若有 local_cache）
/// 5. serve_http（与存储节点同一 HTTP API，但读写经 RPC 透明转发）
#[cfg(feature = "http-server")]
fn run_compute_node_mode(args: &[String]) -> bool {
    let explicit = args.iter().any(|a| a == "--compute-node");
    let data_dir = parse_data_dir(args).or_else(|| std::env::var("PKS_DATA_DIR").ok());
    let server_arg = args
        .iter()
        .find(|a| a.starts_with("--server"))
        .map(|s| s.as_str());
    let addr_str: String = server_arg
        .and_then(|s| parse_http_addr(s, args).map(|x| x.to_string()))
        .or_else(|| std::env::var("PKS_SERVER_HOST").ok())
        .unwrap_or_else(|| "127.0.0.1:3000".to_string());
    let addr: std::net::SocketAddr = addr_str.parse().unwrap_or_else(|e| {
        eprintln!("致命错误: 无效的 --server 地址 '{}': {}", addr_str, e);
        std::process::exit(1);
    });

    // 从 pks.toml 读 [cluster] 配置（计算节点也需要知道集群拓扑）
    let cfg_path = data_dir
        .as_deref()
        .map(std::path::Path::new)
        .map(|d| d.join("pks.toml"))
        .or_else(|| {
            // 无 data_dir 时尝试当前目录 / PKS_CONFIG_PATH
            std::env::var("PKS_CONFIG_PATH")
                .ok()
                .map(std::path::PathBuf::from)
        });

    let cluster_cfg = match cfg_path.as_ref().filter(|p| p.exists()) {
        Some(p) => match pks_db::config::PksConfig::load(p) {
            Ok(c) => c.cluster,
            Err(e) => {
                eprintln!("致命错误: 加载 {} 失败: {}", p.display(), e);
                std::process::exit(1);
            }
        },
        None => {
            if explicit {
                eprintln!("致命错误: --compute-node 需要 pks.toml 配置集群拓扑（[cluster] 段）");
                std::process::exit(1);
            }
            return false; // 非显式且无配置 → 不是计算节点模式
        }
    };

    // 判定角色：显式 --compute-node，或 disaggregated 模式且无 data_dir（无本地存储）
    #[cfg(feature = "distributed")]
    {
        use pks_db::config::ClusterMode;
        let is_compute =
            explicit || (cluster_cfg.mode == ClusterMode::Disaggregated && data_dir.is_none());
        if !is_compute {
            return false;
        }
        run_distributed_compute_node(cluster_cfg, data_dir, addr)
    }

    #[cfg(not(feature = "distributed"))]
    {
        let _ = (explicit, data_dir, addr);
        eprintln!("计算节点模式需要 distributed feature");
        false
    }
}

/// 分布式计算节点启动（run_compute_node_mode 辅助）
#[cfg(feature = "http-server")]
#[cfg(feature = "distributed")]
fn run_distributed_compute_node(
    cluster_cfg: pks_db::config::ClusterConfigSection,
    data_dir: Option<String>,
    addr: std::net::SocketAddr,
) -> bool {
    use pks_db::engine::PksDbBuilder;

    if !cluster_cfg.enabled {
        eprintln!("致命错误: 计算节点模式需 [cluster].enabled = true");
        std::process::exit(1);
    }

    // 🟠-2（审计批次 03）：to_cluster_config 现返回 Result。
    // 计算节点模式是显式分布式部署——节点地址解析失败属致命错误（拓扑不完整），
    // 直接 exit(1) 而非静默降级。原实现 Some/None 二分支，现拆为 Ok(Some)/Ok(None)/Err 三分支。
    let runtime_cluster = match cluster_cfg.to_cluster_config() {
        Ok(Some(c)) => c,
        Ok(None) => {
            eprintln!("致命错误: [cluster] 未启用或配置不完整，无法进入计算节点模式");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("致命错误: [cluster] 配置解析失败: {}", e);
            std::process::exit(1);
        }
    };

    // 构造 RPC 客户端（DSQP JSON over HTTP 转发到存储节点）
    let rpc: std::sync::Arc<dyn pks_db::distributed::remote_backend::NodeRpcClient> =
        std::sync::Arc::new(pks_db::distributed::grpc_node_client::GrpcNodeClient::new(
            &runtime_cluster,
        ));

    // 构造分片路由器（按 [cluster].nodes 建默认 shard map）
    use pks_db::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
    let shard_nodes: Vec<pks_db::distributed::types::NodeAddr> = runtime_cluster
        .nodes
        .iter()
        .map(|n| pks_db::distributed::types::NodeAddr {
            id: n.id,
            rpc_addr: n.rpc_addr,
            internal_addr: None,
            rack_id: None,
        })
        .collect();
    let shard_map =
        build_default_shard_map(4, &shard_nodes, runtime_cluster.replication.node_count);
    let router = std::sync::Arc::new(ShardRouter::new(
        std::sync::Arc::new(ShardConfig::default()),
        shard_map,
        Vec::new(),
    ));

    let mut builder = PksDbBuilder::memory().with_stateless_compute(rpc, router);
    if let Some(ref dir) = data_dir {
        builder = PksDbBuilder::persistent(dir).with_stateless_compute(
            std::sync::Arc::new(pks_db::distributed::grpc_node_client::GrpcNodeClient::new(
                &runtime_cluster,
            )),
            std::sync::Arc::new(ShardRouter::new(
                std::sync::Arc::new(ShardConfig::default()),
                build_default_shard_map(4, &shard_nodes, runtime_cluster.replication.node_count),
                Vec::new(),
            )),
        );
    }
    // Phase 1b: 若配置启用，注入本地缓存（PaxBackend::memory() 纯内存，增量重放预热）
    if cluster_cfg.compute_local_cache {
        let local_cache = std::sync::Arc::new(pks_db::storage::pax_backend::PaxBackend::new());
        builder = builder.with_compute_local_cache(local_cache);
    }
    let db = builder.build().unwrap_or_else(|e| {
        eprintln!("致命错误: 构建计算节点失败: {}", e);
        std::process::exit(1);
    });

    // 启动计算节点（增量重放预热缓存，若有 local_cache）
    if let Some(cn) = db.compute_node()
        && let Err(e) = cn.start()
    {
        tracing::warn!(error = %e, "计算节点 start 失败（继续服务，无缓存预热）");
    }

    eprintln!(
        "PKS-DB v{} — Compute Node (stateless, forwards to storage nodes)",
        pks_db::PKS_DB_VERSION
    );
    let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| {
        eprintln!("致命错误: 创建 tokio runtime 失败: {}", e);
        std::process::exit(1);
    });
    rt.block_on(async move {
        pks_db::mcp::http::serve_http(db, addr)
            .await
            .unwrap_or_else(|e| {
                eprintln!("致命错误: HTTP server 启动失败: {}", e);
                std::process::exit(1);
            });
    });
    true
}

/// HTTP 服务器模式：启动 HTTP Server（三足鼎立架构）
///
/// 架构说明：
/// - POST /mcp  → AI Agent (MCP协议)
/// - POST /dsqp → 机器/微服务 (DSQP直通)
/// - POST /sql  → 人类/BI工具 (SQL分析)
///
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
            if db.is_distributed()
                && let Some(dist_rt) = db.distributed()
            {
                // D6: 安装 rebalance 触发器（后台线程检测到不均衡时回调）
                dist_rt.install_rebalance_trigger();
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
        http_arg.split_once('=').map(|x| x.1)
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
