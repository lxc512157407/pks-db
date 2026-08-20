//! rmcp 3.x 协议引擎骨架（Plan24 P0 Wave A 目标替换）。
//!
//! 本模块在 `mcp-sdk` feature 开启时提供 rmcp Tower service 挂载点；
//! feature 关闭时完全不编译，现有自研引擎继续服务。
//!
//! # 当前状态：Spike 骨架（58 行）
//!
//! - `serve_rmcp()` 返回 `None`，调用方 fallback 到自研 `serve()`
//! - 无实际 Tower service 构造、无协议解析、无工具分发
//! - 若 Wave A 验证通过，此文件将被完整实现替换；若验证失败，应降级为
//!   `examples/rmcp_spike/` 或从 `src/` 移除，避免骨架代码混入主树
//!
//! # 架构位置
//!
//! ```text
//! POST /mcp
//!   ├── http.rs auth 分支（SM9/APIKey/Bearer）— 认证在 rmcp 之外
//!   ├── handle_mcp_post (http_mcp.rs)
//!   │     ├── #[cfg(feature = "mcp-sdk")]  → serve_rmcp() → rmcp Tower service
//!   │     └── #[cfg(not(...))]            → server.handle_raw() → 自研 JSON-RPC
//!   └── 返回 Response
//! ```
//!
//! # Spike 阶段目标
//!
//! 1. 确认 rmcp `transport-streamable-http-server` feature 存在且不含 OAuth 中间件
//! 2. 确认 Tower service 可挂到现有 hyper 路由
//! 3. 确认 SM9 认证分支在 rmcp 之前短路
//! 4. 确认旧客户端 2025-11-25 initialize 互操作
//! 5. 确认依赖体积无 axum/reqwest/oauth2/aws_lc_rs
//!
//! # Wave A 完成后
//!
//! 本文件将包含完整 rmcp server handler 实现，替换：
//! - `handlers.rs`（initialize/tools/list/tools/call/resources/prompts）
//! - `jsonrpc.rs`（协议层）
//! - `registry.rs`（schema 手写 → `#[tool]` 宏）
//! - `tools.rs`（content/isError 包装 → CallToolOutput）
//!
//! 不动：`http.rs` 认证路由层 + `tools_translate/route/transact/admin.rs` 业务语义

use crate::engine::PksDb;
use std::sync::Arc;

/// rmcp 引擎入口（Tower service 工厂）。
///
/// # 参数
/// - `db`: PksDb 实例（已认证请求共享）
///
/// # 返回
/// - `Some(())`：rmcp service 已启动并接管请求
/// - `None`：rmcp feature 未开启 / 初始化失败，调用方应 fallback 到 `serve()`
///
/// # Spike 阶段
///
/// 当前为占位实现，返回 `None` 让自研引擎继续服务。
/// Spike 验证通过后替换为真实 Tower service 构造。
#[cfg(feature = "mcp-sdk")]
pub fn serve_rmcp(_db: Arc<PksDb>) -> Option<()> {
    // TODO: spike 阶段先确认 rmcp 依赖可解析 + 类型存在
    // 编译通过后替换为真实 Tower service 构造
    tracing::warn!(target: "mcp", "rmcp engine not yet implemented — spike in progress");
    None
}

