/// DSQP Streamable HTTP Transport — 2025-11-25 协议
///
/// 实现 DSQP Streamable HTTP 传输层（替代旧版 HTTP+SSE 双端点模式）：
///   POST /dsqp         → DSQP 请求（单条或批量）
///     - Accept: application/json → 同步 JSON 响应
///     - Accept: text/event-stream → SSE 流式响应
///   GET  /dsqp         → SSE 连接（服务端推送 notifications）
///   DELETE /dsqp       → 关闭 session
///   GET  /health       → 健康检查
///
/// 2025-11-25 新增：
///   - Mcp-Session-Id header 管理
///   - SSE 流式响应（text/event-stream）
///   - 会话创建与关闭
///   - CORS 支持
///
/// 安全限制：
///   - MAX_BODY_SIZE: 32MB（防止内存耗尽 DoS）
///   - MAX_BATCH_COUNT: 1000（防止批量请求耗尽线程池）
///
/// 用法：pks-db --server 127.0.0.1:3000
use crate::engine::PksDb;
use crate::protocol::rate_limiter::RateLimiter;
// Dashboard 静态资源服务（plan26 0.1）
use super::http_static;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;

use super::admin;
use super::http_dsqp;
use super::http_helpers::{
    health_response, json_response, k8s_healthz_response, k8s_readyz_response,
    not_found_response, prometheus_metrics_response,
    rate_limited_response, sse_heartbeat_response, unauthorized_response,
};
use super::http_security::{apply_cors_policy, check_auth};
use super::http_session::SessionManager;
#[cfg(feature = "sql-compat")]
use super::http_sql;
use super::server::McpServer;
use crate::auth::session::SessionStore;
#[cfg(feature = "distributed")]
use crate::distributed::leader_redirect::is_write_operation;

/// 最大请求体大小（32MB）——实装拷贝在 `http_dsqp` / `http_sql`（模块拆分后各自私有常量）；
/// 本常量为拆分遗留锚点，保留模块级文档语义。
#[allow(dead_code)]
const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

/// 请求体硬上限（32MB，codeview 2026-09-29 统一收口）。
///
/// 所有 `into_body().collect()` 都必须经 [`collect_capped`] 以本值封顶——
/// Content-Length 预检可被 chunked 绕过（声明小、实发大），collect 全额
/// 缓冲后检查则留 OOM 窗口；流中越过即断。
/// 适用面：/dsqp（单条+批量）、/sql、admin /api/config PUT、快照导入。
pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// 流式有界收集：逐 frame 累计，越过 `cap` 即断流返回 Err。
///
/// 不用 `http_body_util::Limited`：根 crate 的 feature 联合面下依赖版本
/// 统一使 `Limited<B>: Body` 的 bound 推导失败（E0599，2026-09-30 实锤，
/// 单 crate 面可编译故此前的定向验证没拦住）。本函数只依赖 `BodyExt`
/// supertrait 蕴含的 `Data: Buf`（`into_data` + `copy_to_bytes`），全部
/// feature 面可编译；语义等价：流中封顶，越过即断（错误细节丢弃，与
/// 各调用点原 `Err(_) =>` 处理一致）。
pub async fn collect_capped<B>(
    body: B,
    cap: usize,
) -> Result<hyper::body::Bytes, std::io::Error>
where
    B: http_body_util::BodyExt + Unpin,
{
    use http_body_util::BodyExt as _;
    use hyper::body::Buf as _;
    let mut body = body;
    let mut total = 0usize;
    let mut chunks: Vec<hyper::body::Bytes> = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| std::io::Error::other("body read error"))?;
        if let Ok(mut data) = frame.into_data() {
            let n = data.remaining();
            total = total.saturating_add(n);
            if total > cap {
                return Err(std::io::Error::other(format!(
                    "body exceeds {cap} bytes"
                )));
            }
            chunks.push(data.copy_to_bytes(n));
        }
    }
    Ok(chunks.concat().into())
}

/// 最大批量请求数量
pub const MAX_BATCH_COUNT: usize = 1000;

/// B39: 最大并发连接数（防止 Slowloris / 连接数 OOM）
const MAX_CONCURRENT_CONNECTIONS: usize = 1024;

/// SM9 用户认证器句柄类型。
///
/// crypto-gm 启用 = `Option<Arc<Sm9Authenticator>>`；关闭 = `Option<()>`（恒 None，
/// SM9 认证路径整体不编译，请求全部走 API Key）。两种情况下 None 语义一致。
#[cfg(feature = "crypto-gm")]
pub(super) type Sm9AuthRef = Option<Arc<crate::auth::Sm9Authenticator>>;
#[cfg(not(feature = "crypto-gm"))]
pub(super) type Sm9AuthRef = Option<()>;

// ── 访问记录辅助 ──────────────────────────────────────────────────────────────

/// 从 HTTP 请求提取尝试访问的主体 ID（用于访问记录，认证前）。
///
/// 返回规则：
/// - SM9 Authorization 头含 `id=` → 提取该 identity（未验签，仅用于追溯）
/// - 其他 Authorization 头 → "api_key_user"
/// - 无 Authorization 头 → "anonymous"
pub(crate) fn extract_agent_id<B>(req: &Request<B>) -> String {
    if let Some(auth_header) = req.headers().get("authorization")
        && let Ok(s) = auth_header.to_str()
    {
        if let Some(rest) = s.strip_prefix("SM9 ")
            && let Some(id) = rest.strip_prefix("id=")
        {
            return id.to_string();
        }
        return "api_key_user".to_string();
    }
    "anonymous".to_string()
}

/// 记录访问日志（fail-open，不阻断主流程）。
pub(crate) fn record_access_log(
    audit_manager: &crate::protocol::audit_log::AuditLogManager,
    method: &Method,
    path: &str,
    agent_id: &str,
    result: &str,
    client_addr: &str,
) {
    let _ = audit_manager.record_access(
        method.as_str(),
        path,
        agent_id,
        result,
        None, // trace_id 在 DSQP 层记录，HTTP 层暂无统一 header
        Some(client_addr),
    );
}

// ===== 模块拆分（2026-09-26，自原 1990 行单文件按层拆出）=====
// HTTP 服务器启动（serve_http：监听/信号/并发闸）
mod http_handle_request;
mod server;
pub use server::serve_http;
// 主请求路由
mod router;
// 管理面 API（/api/* 路由族）
mod admin_api;
mod admin_api_ext;
// DSQP/会话/Leader 重定向/2PC RPC
mod session_rpc;

pub use session_rpc::*;
// 层级修正：拆分后子模块的 super 少一层，re-export crate 根符号
pub(crate) use super::http_security;
pub(crate) use super::sm9_auth_middleware;
pub(crate) use admin_api::*;
pub(crate) use admin_api_ext::*;
pub(crate) use router::*;
pub(crate) use server::*;

#[cfg(test)]
mod http_route_probe_tests;
pub use http_handle_request::handle_request;
