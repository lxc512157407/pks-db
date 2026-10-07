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
// Plan34 S5-批D 别名区：域内文件 root 时代 crate:: 路径零改动
pub use pks_engine as engine;
pub use pks_executor as executor;
// protocol → pks_protocol 合成块 + audit_log 族回转 pks_executor（root shim 同构）
pub mod protocol {
    pub use pks_common::protocol_types::FilterOp;
    pub use pks_common::protocol_types::filter;
    pub use pks_executor::audit::audit_log;
    pub use pks_executor::audit::audit_log_helpers;
    pub use pks_protocol::*;
}
pub use pks_auth as auth;
pub use pks_config as config;
// crypto → pks_crypto::crypto 子模块（root shim = pks_crypto::crypto::*，含 rng）
pub use pks_crypto::crypto;
// monitoring → pks_obs::monitoring 合成块（HealthStatusValue 等在 monitoring 模块根）
pub mod monitoring {
    pub use pks_obs::monitoring::*;
}
pub use pks_common::entity;
pub use pks_common::error;
#[cfg(feature = "datafusion-integration")]
pub use pks_datafusion as datafusion;
#[cfg(feature = "distributed")]
pub use pks_distributed as distributed;
pub use pks_obs::net_guard;
#[cfg(feature = "sql-compat")]
pub use pks_sql_compat as sql_compat;
// storage → root src/storage/mod.rs 同构合成门面（mcp 消费的 15 子域实测面）
pub mod storage {
    pub mod pks_backend {
        pub use pks_common::storage_backend::*;
        pub use pks_common::value::{CompactValue, Row};
    }
    pub use pks_common::binary_codec;
    pub use pks_common::pipeline_types as pipeline;
    #[cfg(feature = "vector-search")]
    pub use pks_fulltext::bm25;
    #[cfg(feature = "gpu")]
    pub use pks_gpu::gpu;
    pub use pks_storage::adaptive_cache;
    pub use pks_storage::pax_backend;
    pub use pks_storage::saga;
    pub use pks_storage::tiered_store;
    pub use pks_storage::wal;
    #[cfg(feature = "vector-search")]
    pub use pks_vector::vector;
}
// hooks → pks_hooks（AccessCtx/AccessResult 消费面）
pub use pks_hooks as hooks;
// mcp 自指（域内 crate::mcp::X 路径）
pub mod mcp {
    pub use crate::*;
}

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
#[cfg(feature = "tls")]
pub(crate) mod http_tls;
/// admin_gate（B 类配置热调管理员门，plan26 1.4）re-export：集成测试与
/// admin handler 经 `pks_db::mcp::admin_gate` 使用。
#[cfg(feature = "http-server")]
pub use http_security::{AdminGateDecision, admin_gate, admin_gate_from_header};
#[cfg(feature = "http-server")]
pub mod http_session;
#[cfg(feature = "http-server")]
#[cfg(feature = "sql-compat")]
mod http_sql;
/// Dashboard 静态资源服务（plan26 0.1：build.rs 嵌入清单 + SPA fallback）
#[cfg(feature = "http-server")]
pub mod http_static;
#[cfg(feature = "http-server")]
#[cfg(feature = "crypto-gm")]
mod sm9_auth_middleware;
/// `/api/sql` HTTP 入口胶水（Plan34 #9 环破：自 sql_compat/handler.rs 挪入——
/// 它消费 PksSqlRouter/TxnSessionRegistry 是 sql_compat→datafusion 反向边的
/// 唯一实体；归位 HTTP 服务域后 sql_compat 留纯翻译层，环断）。
#[cfg(feature = "sql-compat")]
pub mod sql_http_handler;

pub use server::McpServer;

#[cfg(test)]
mod mcp_input_validation_attack_tests;

#[cfg(test)]
pub mod dsqp_test_support;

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

#[cfg(all(test, feature = "http-server", feature = "datafusion-integration"))]
mod mcp_tools_migration_tests;

#[cfg(all(test, feature = "http-server", feature = "datafusion-integration"))]
mod mcp_tools_import_export_tests;

#[cfg(test)]
mod mcp_tools_call_dsqp_tests;

#[cfg(test)]
mod plan35_version_negotiation_tests;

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

/// `/sql` 端点 RBAC 端到端回归（身份管线三层链路：scope → identity_aware → 门）。
#[cfg(all(test, feature = "sql-compat", feature = "datafusion-integration"))]
mod http_sql_rbac_tests;

#[cfg(all(test, feature = "http-server"))]
mod round05_http_security_tests;

// plan51 §四 simd-json 选型基准（--ignored 手动跑，不进常规回归）
#[cfg(test)]
mod simd_json_bench_tests;
