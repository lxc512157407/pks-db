//! Admin API：速率限制配置视图（plan26 3.4）。
//!
//! GET /api/limits —— 生效配置（运行时覆盖 > [rate_limit] 段基线）+ 客户端统计。
//! PUT /api/limits —— A 类热调：window_secs / max_requests 原子覆盖即时生效；
//!                    max_clients / cleanup_interval_secs 构建期固化，改动需重启。
//!
//! limiter 是 serve_http 构造的进程级对象（http.rs），不在 McpServer 里——
//! 端点经全局静态注册表拿引用（见 [`set_global_limiter`]），与 GPU 阈值的
//! 进程级 static 模式一致。

use super::{err, ok};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;

use std::sync::{Arc, OnceLock};

use crate::protocol::rate_limiter::RateLimiter;

/// 进程级 limiter 注册：serve_http 启动时注入，测试可直接构造注入。
static GLOBAL_LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();

/// 注册进程级 limiter（serve_http 调用；重复调用保留首个——生产单 server）。
pub fn set_global_limiter(limiter: Arc<RateLimiter>) {
    let _ = GLOBAL_LIMITER.set(limiter);
}

/// 读取进程级 limiter（None = HTTP 服务未启动，例如嵌入式形态）。
fn global_limiter() -> Option<&'static Arc<RateLimiter>> {
    GLOBAL_LIMITER.get()
}

/// GET /api/limits
pub fn handle_get_limits() -> Result<Response<Full<Bytes>>, hyper::Error> {
    let Some(limiter) = global_limiter() else {
        return Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "running": false,
                "message": "HTTP server not started (embedded mode); showing config baseline only",
            })),
        ));
    };
    let cfg = limiter.effective_config();
    let (client_count, _) = limiter.cache_stats();
    let data = json!({
        "running": true,
        "window_secs": cfg.window_secs,
        "max_requests": cfg.max_requests,
        "max_clients": cfg.max_clients.get(),
        "cleanup_interval_secs": cfg.cleanup_interval_secs,
        "client_count": client_count,
        "notes": "window_secs/max_requests hot-swappable (A); max_clients/cleanup_interval_secs fixed at build time (C)",
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// PUT /api/limits —— Body: { "window_secs": u64?, "max_requests": u32? }
///
/// 只热调 A 类两参；传 0 解除覆盖回落基线。缺省字段不动。
pub async fn handle_put_limits<B>(
    req: hyper::Request<B>,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    let Some(limiter) = global_limiter() else {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err("HTTP server not started; nothing to tune"),
        ));
    };

    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {e}")),
            ));
        }
    };

    // 当前生效值起步，允许部分字段提交
    let cur = limiter.effective_config();
    let mut window = cur.window_secs;
    let mut max_req = cur.max_requests;

    if let Some(v) = body.get("window_secs") {
        let Some(w) = v.as_u64() else {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("window_secs must be a non-negative integer"),
            ));
        };
        window = w;
    }
    if let Some(v) = body.get("max_requests") {
        match v.as_u64() {
            Some(m) if m <= u32::MAX as u64 => max_req = m as u32,
            _ => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("max_requests must be an integer in [0, u32::MAX]"),
                ));
            }
        }
    }

    // 生效后双零校验：window=0 且 max=0 等于无限流——允许（0 语义 = 解除覆盖回落
    // 基线；两参同时显式置 0 视为管理员明确要求回落，非法组合是 0/0 之外的场景）。
    limiter.set_runtime_params(window, max_req);

    let cfg = limiter.effective_config();
    let data = json!({
        "window_secs": cfg.window_secs,
        "max_requests": cfg.max_requests,
        "message": format!(
            "rate limits updated: window={}s max_requests={} (runtime override, reverts on restart)",
            cfg.window_secs, cfg.max_requests
        ),
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}
