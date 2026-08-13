/// MCP (Model Context Protocol) Server — 轻量自研实现
///
/// 基于 JSON-RPC 2.0，暴露 PKS-DB 全部 DSQP 能力给 AI Agent。
/// 协议版本：2025-11-25
///
/// 支持两种传输层：
///   - stdio（默认）：stdin/stdout 逐行 JSON，适合 CLI / Agent 子进程
///   - Streamable HTTP（--mcp-http）：Hyper 1.x，支持 SSE 流式响应
///
/// 2025-11-25 变更：
///   - 协议版本从 2024-11-05 升级到 2025-11-25
///   - 支持 Streamable HTTP 传输（SSE 响应 + Session 管理）
///   - 结构化 tool output（isError 字段）
///   - tool annotations（readOnlyHint/destructiveHint 等）
///
/// 零额外依赖，只用 serde_json + tokio + hyper（已在项目中）。
pub mod server;

#[cfg(feature = "http-server")]
pub mod admin;
#[cfg(feature = "http-server")]
pub mod http;
#[cfg(feature = "http-server")]
mod http_dsqp;
#[cfg(feature = "http-server")]
pub mod http_helpers;
#[cfg(feature = "http-server")]
mod http_mcp;
#[cfg(feature = "http-server")]
mod http_security;
#[cfg(feature = "http-server")]
pub mod http_session;
#[cfg(feature = "http-server")]
#[cfg(feature = "sql-compat")]
mod http_sql;
#[cfg(feature = "http-server")]
pub mod http_sse;
#[cfg(feature = "http-server")]
#[cfg(feature = "crypto-gm")]
mod sm9_auth_middleware;

pub use server::McpServer;

#[cfg(test)]
mod mcp_input_validation_attack_tests;

#[cfg(test)]
mod mcp_input_validation_tests;

#[cfg(test)]
mod mcp_jsonrpc_tests;

#[cfg(test)]
mod mcp_module_coverage_supplement_tests;

#[cfg(test)]
mod mcp_registry_boundary_tests;

#[cfg(test)]
mod mcp_registry_tests;

#[cfg(test)]
mod mcp_server_tools_route_tests;

#[cfg(test)]
mod mcp_server_tools_tests;

#[cfg(test)]
mod mcp_tools_admin_tests;

#[cfg(test)]
mod mcp_tools_call_dsqp_tests;

#[cfg(test)]
mod mcp_tools_route_tests;

#[cfg(test)]
mod mcp_tools_transact_tests;

#[cfg(test)]
mod mcp_tools_translate_coverage_supplement_tests;

#[cfg(test)]
mod mcp_tools_translate_deep_tests;

#[cfg(test)]
mod mcp_security_hardening_tests;

#[cfg(test)]
mod mcp_protocol_attack_tests;

#[cfg(test)]
mod mcp_session_registry_attack_tests;

#[cfg(test)]
mod mcp_dsqp_routing_attack_tests;

#[cfg(test)]
mod mcp_dsqp_semantic_consistency_tests;

#[cfg(test)]
mod mcp_field_security_attack_tests;

#[cfg(test)]
mod mcp_concurrency_boundary_attack_tests;

#[cfg(test)]
mod mcp_audit_backup_attack_tests;

#[cfg(test)]
mod mcp_cpu_dos_attack_tests;

#[cfg(test)]
mod mcp_production_stability_tests;

#[cfg(all(test, feature = "http-server"))]
mod http_attack_tests;

#[cfg(all(test, feature = "http-server"))]
mod round05_http_security_tests;
