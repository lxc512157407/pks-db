//! Admin API：会话管理（plan26 3.7）。
//!
//! GET    /api/sessions       —— 活跃会话清单（脱敏：不含 session_id，
//!                               踢出句柄用 seq 单调序号）+ 构建期策略
//!                               （TTL/配额/freshness 窗口）。
//! DELETE /api/sessions/{seq} —— 踢出会话（B 类危险操作：admin_gate 门）。
//! POST   /api/sessions/sweep —— 主动清扫过期会话（内存回收）。
//!
//! 分类定案（前置核验 2026-08-22）：
//! - TTL / max_sessions_per_principal / freshness 窗口 = SessionStore 构造期
//!   字段（已颁发会话的 expires_at 已烘入实例），运行时改不回溯 → **C 类**：
//!   GET 报告基线 + "改动需重启"，不提供热调端点（假热切换清零原则）。
//! - 会话列表 / 踢出 = 运行时管理操作 → 本模块实现；踢出走 admin_gate。
//! - 踢出句柄用 seq 而非 id 前缀：所有 id 共享字面前缀 `pks_sess_{ts}`，
//!   短前缀恒歧义、长前缀泄漏 token 熵。
//!
//! SessionStore 是 serve_http 构造的进程级对象（不在 McpServer 里）——
//! 与 GLOBAL_LIMITER（plan26 3.4）同款 OnceLock 进程级注册模式。

use super::{err, ok};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;

use std::sync::{Arc, OnceLock};

use crate::auth::session::SessionStore;

/// 进程级 SessionStore 注册：serve_http 启动时注入，测试可直接构造注入。
static GLOBAL_SESSIONS: OnceLock<Arc<SessionStore>> = OnceLock::new();

/// 注册进程级 SessionStore（serve_http 调用；重复调用保留首个——生产单 server）。
pub fn set_global_sessions(store: Arc<SessionStore>) {
    let _ = GLOBAL_SESSIONS.set(store);
}

/// 读取进程级 SessionStore（None = HTTP 服务未启动，例如嵌入式形态）。
fn global_sessions() -> Option<&'static Arc<SessionStore>> {
    GLOBAL_SESSIONS.get()
}

/// 进程级 SessionStore 的 Option 视图（用户管理面踢会话联动用；
/// 返回 Arc 克隆避免借用生命周期逃逸）。
pub fn try_global_sessions() -> Option<Arc<SessionStore>> {
    GLOBAL_SESSIONS.get().cloned()
}

/// GET /api/sessions
pub fn handle_get_sessions() -> Result<Response<Full<Bytes>>, hyper::Error> {
    let Some(store) = global_sessions() else {
        return Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "running": false,
                "message": "HTTP server not started (embedded mode); no auth session store",
            })),
        ));
    };
    let (ttl, max_per_principal, policy) = store.policy_snapshot();
    let sessions: Vec<serde_json::Value> = store
        .list_sessions()
        .iter()
        .map(|v| {
            json!({
                "seq": v.seq,
                "principal_id": v.principal_id,
                "created_at": v.created_at,
                "last_active": v.last_active,
                "expires_at": v.expires_at,
                "last_auth": v.last_auth,
            })
        })
        .collect();
    let data = json!({
        "running": true,
        "active_count": store.active_count(),
        "sessions": sessions,
        "policy": {
            "ttl_secs": ttl,
            "max_sessions_per_principal": max_per_principal,
            "write_freshness_window_secs": policy.write_window_secs,
            "schema_freshness_window_secs": policy.schema_window_secs,
        },
        "notes": "list/kick are runtime ops (kick handle = seq); ttl/quota/freshness windows are fixed at build time (class-C, restart to change); session ids never leave the server",
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// DELETE /api/sessions/{seq} —— B 类危险操作（踢出即断连），admin_gate 门。
///
/// seq 是 GET /api/sessions 回传的踢出句柄（进程内单调序号）。
pub fn handle_delete_session(
    seq_str: &str,
    admin_decision: crate::mcp::http_security::AdminGateDecision,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    use crate::mcp::http_security::AdminGateDecision as D;
    match admin_decision {
        D::Deny(reason) => {
            return Ok(json_response(StatusCode::FORBIDDEN, &err(reason)));
        }
        D::DevAllowed => {
            tracing::warn!("session kick in dev mode (no admin key configured)");
        }
        D::Allow => {}
    }

    let Some(store) = global_sessions() else {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err("HTTP server not started; no session store"),
        ));
    };
    let Ok(seq) = seq_str.parse::<u64>() else {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("session handle must be a seq integer (see GET /api/sessions)"),
        ));
    };
    if store.invalidate_by_seq(seq) {
        Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "kicked": 1,
                "message": format!("session #{seq} invalidated"),
            })),
        ))
    } else {
        Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("no active session with seq {seq}")),
        ))
    }
}

/// POST /api/sessions/sweep —— 主动清扫过期会话（幂等内存回收，A 类操作）。
pub fn handle_sweep_sessions() -> Result<Response<Full<Bytes>>, hyper::Error> {
    let Some(store) = global_sessions() else {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err("HTTP server not started; no session store"),
        ));
    };
    let swept = store.sweep_expired();
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "swept": swept,
            "active_count": store.active_count(),
        })),
    ))
}
