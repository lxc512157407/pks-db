/// MCP HTTP Transport — Hyper 1.x 实现
///
/// 通过 HTTP POST 暴露 MCP JSON-RPC 接口：
///   POST /mcp          → 处理 MCP 请求
///   GET  /health       → 健康检查
///
/// 用法：pks-db --mcp-http 0.0.0.0:3000

use crate::engine::PksDb;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, Method, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;

use super::server::McpServer;

/// 启动 MCP HTTP Server（阻塞运行）
pub async fn serve_http(db: PksDb, addr: SocketAddr) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = Arc::new(McpServer::new(db));
    let listener = TcpListener::bind(addr).await?;
    eprintln!("PKS-DB MCP Server listening on http://{}", addr);
    eprintln!("  POST /mcp     → JSON-RPC MCP requests");
    eprintln!("  GET  /health  → Health check");

    loop {
        let (stream, _remote) = listener.accept().await?;
        let io = TokioIo::new(stream);
        let server = Arc::clone(&server);

        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let server = Arc::clone(&server);
                async move {
                    handle_request(req, &server).await
                }
            });

            if let Err(err) = http1::Builder::new().serve_connection(io, service).await {
                eprintln!("HTTP connection error: {}", err);
            }
        });
    }
}

async fn handle_request(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let path = req.uri().path();
    let method = req.method().clone();

    match (method, path) {
        // 健康检查
        (Method::GET, "/health") => {
            Ok(json_response(StatusCode::OK, &json!({
                "status": "ok",
                "server": "pks-db-mcp",
                "version": env!("CARGO_PKG_VERSION")
            })))
        }

        // MCP JSON-RPC 端点
        (Method::POST, "/mcp") => {
            let body = req.collect().await.unwrap().to_bytes();
            let body_str = match std::str::from_utf8(&body) {
                Ok(s) => s,
                Err(_) => {
                    return Ok(json_response(StatusCode::BAD_REQUEST, &json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": "Invalid UTF-8" }
                    })));
                }
            };

            let response = server.handle_raw(body_str);
            Ok(json_response(StatusCode::OK, &serde_json::to_value(&response).unwrap()))
        }

        // 批量 JSON-RPC（JSON-RPC 2.0 Batch）
        (Method::POST, "/mcp/batch") => {
            let body = req.collect().await.unwrap().to_bytes();
            let body_str = match std::str::from_utf8(&body) {
                Ok(s) => s,
                Err(_) => {
                    return Ok(json_response(StatusCode::BAD_REQUEST, &json!({
                        "jsonrpc": "2.0", "id": null,
                        "error": { "code": -32700, "message": "Invalid UTF-8" }
                    })));
                }
            };

            // 解析为数组
            let requests: Vec<serde_json::Value> = match serde_json::from_str(body_str) {
                Ok(arr) => arr,
                Err(e) => {
                    return Ok(json_response(StatusCode::BAD_REQUEST, &json!({
                        "jsonrpc": "2.0", "id": null,
                        "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                    })));
                }
            };

            let responses: Vec<serde_json::Value> = requests.iter()
                .map(|req| serde_json::to_value(server.handle_raw(&req.to_string())).unwrap())
                .collect();

            Ok(json_response(StatusCode::OK, &serde_json::to_value(&responses).unwrap()))
        }

        // 404
        _ => {
            Ok(json_response(StatusCode::NOT_FOUND, &json!({
                "error": "Not Found",
                "available_endpoints": ["/mcp", "/mcp/batch", "/health"]
            })))
        }
    }
}

fn json_response(status: StatusCode, body: &serde_json::Value) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap();
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "POST, GET, OPTIONS")
        .header("Access-Control-Allow-Headers", "Content-Type")
        .body(Full::new(Bytes::from(json_str)))
        .unwrap()
}
