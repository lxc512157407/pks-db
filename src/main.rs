use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

fn main() {
    tracing_subscriber::fmt::init();

    // --mcp 模式：启动 MCP Server（stdio JSON-RPC）
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--mcp") {
        eprintln!("PKS-DB v{} — MCP Server (stdio)", pks_db::PKS_DB_VERSION);
        let db = PksDb::open_memory().expect("open db failed");
        let server = pks_db::mcp::McpServer::new(db);
        server.serve();
        return;
    }

    // --mcp-http 模式：启动 MCP HTTP Server（Hyper 1.x，需要 http-server feature）
    #[cfg(feature = "http-server")]
    {
        if let Some(http_arg) = args.iter().find(|a| a.starts_with("--mcp-http")) {
            let addr_str = if http_arg.contains('=') {
                http_arg.splitn(2, '=').nth(1).unwrap_or("0.0.0.0:3000")
            } else {
                args.iter().position(|a| a == http_arg)
                    .and_then(|i| args.get(i + 1))
                    .map(|s| s.as_str())
                    .unwrap_or("0.0.0.0:3000")
            };
            let addr: std::net::SocketAddr = addr_str.parse().expect("invalid address for --mcp-http, use host:port");
            let db = PksDb::open_memory().expect("open db failed");
            let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
            rt.block_on(async {
                pks_db::mcp::http::serve_http(db, addr).await.expect("HTTP server error");
            });
            return;
        }
    }

    println!("PKS-DB v{}", pks_db::PKS_DB_VERSION);
    let db = PksDb::open_memory().expect("open db failed");
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }).expect("create table failed");
    for (name, age) in [("Alice", 28), ("Bob", 35), ("Carol", 24)] {
        let req = DsqpRequest { operation: DsqpOperation::Insert, table: "users".into(), data: json!({"name": name, "age": age}), ..Default::default() };
        let _ = db.execute(&req).expect("insert failed");
    }
    let req = DsqpRequest { operation: DsqpOperation::Select, table: "users".into(), ..Default::default() };
    let res = db.execute(&req).expect("select failed");
    println!("users: {} rows", res.total.unwrap_or(0));
    let stats = db.cache_stats();
    println!("cache: {} entries, {} hits", stats.entries, stats.total_hits);
    println!("PKS-DB OK!");
}
