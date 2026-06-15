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
        if run_mcp_http_mode(&args) {
            return;
        }
    }
    run_demo();
}

/// MCP stdio 模式：启动 JSON-RPC over stdio
fn run_mcp_mode(args: &[String]) -> bool {
    if !args.iter().any(|a| a == "--mcp") {
        return false;
    }
    eprintln!(
        "PKS-DB v{} — MCP Server (stdio, protocol 2025-11-25)",
        pks_db::PKS_DB_VERSION
    );
    let db = PksDb::open_memory().expect("MCP: 打开数据库失败");
    let server = pks_db::mcp::McpServer::new(db);
    server.serve();
    true
}

/// MCP HTTP 模式：启动 Hyper HTTP Server
#[cfg(feature = "http-server")]
fn run_mcp_http_mode(args: &[String]) -> bool {
    let http_arg = match args.iter().find(|a| a.starts_with("--mcp-http")) {
        Some(a) => a,
        None => return false,
    };
    let addr_str = parse_http_addr(http_arg, args).unwrap_or("0.0.0.0:3000");
    let addr: std::net::SocketAddr = addr_str
        .parse()
        .expect("无效的 --mcp-http 地址，请使用 host:port 格式");
    let db = PksDb::open_memory().expect("HTTP: 打开数据库失败");
    let rt = tokio::runtime::Runtime::new().expect("创建 tokio runtime 失败");
    rt.block_on(async {
        pks_db::mcp::http::serve_http(db, addr)
            .await
            .expect("HTTP server 错误");
    });
    true
}

/// 解析 --mcp-http 的地址参数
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

/// 演示模式：创建表、插入数据、查询
fn run_demo() {
    println!("PKS-DB v{}", pks_db::PKS_DB_VERSION);
    let db = PksDb::open_memory().expect("演示: 打开数据库失败");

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
    .expect("创建演示表失败");
}

/// 插入演示数据
fn insert_demo_data(db: &PksDb) {
    for (name, age) in [("Alice", 28), ("Bob", 35), ("Carol", 24)] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": name, "age": age}),
            ..Default::default()
        };
        db.execute(&req).expect("演示插入失败");
    }
}

/// 查询并打印演示数据
fn query_demo_data(db: &PksDb) {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let res = db.execute(&req).expect("演示查询失败");
    println!("users: {} rows", res.total.unwrap_or(0));
}
