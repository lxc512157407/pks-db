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
mod http_security;
/// admin_gate（B 类配置热调管理员门，plan26 1.4）re-export：集成测试与
/// admin handler 经 `pks_db::mcp::admin_gate` 使用。
#[cfg(feature = "http-server")]
pub use http_security::{AdminGateDecision, admin_gate, admin_gate_from_header};
#[cfg(feature = "http-server")]
pub mod http_session;
/// Dashboard 静态资源服务（plan26 0.1：build.rs 嵌入清单 + SPA fallback）
#[cfg(feature = "http-server")]
pub mod http_static;
#[cfg(feature = "http-server")]
#[cfg(feature = "sql-compat")]
mod http_sql;
/// `/api/sql` HTTP 入口胶水（Plan34 #9 环破：自 sql_compat/handler.rs 挪入——
/// 它消费 PksSqlRouter/TxnSessionRegistry 是 sql_compat→datafusion 反向边的
/// 唯一实体；归位 HTTP 服务域后 sql_compat 留纯翻译层，环断）。
#[cfg(feature = "sql-compat")]
pub mod sql_http_handler;
#[cfg(feature = "http-server")]
#[cfg(feature = "crypto-gm")]
mod sm9_auth_middleware;

pub use server::McpServer;

#[cfg(test)]
mod mcp_input_validation_attack_tests;

#[cfg(test)]
mod mcp_input_validation_tests;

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
