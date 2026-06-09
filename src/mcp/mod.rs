/// MCP (Model Context Protocol) Server — 轻量自研实现
///
/// 基于 JSON-RPC 2.0，暴露 PKS-DB 全部 DSQP 能力给 AI Agent。
/// 支持两种传输层：
///   - stdio（默认）：stdin/stdout 逐行 JSON，适合 CLI / Agent 子进程
///   - HTTP（--mcp-http）：Hyper 1.x HTTP POST，适合远程调用
///
/// 零额外依赖，只用 serde_json + tokio（已在项目中）。
pub mod server;

#[cfg(feature = "http-server")]
pub mod http;

pub use server::McpServer;
