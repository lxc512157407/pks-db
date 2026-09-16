//! Admin API：WAL/攒批窗口热调（plan26 3.6）。
//!
//! GET /api/wal —— 生效攒批策略（运行时覆盖 > 构建期基线）。
//! PUT /api/wal —— A 类热调：max_batch / max_wait_ms / flush_bytes_threshold /
//!                 max_size 原子覆盖，下一批生效。
//!
//! 前置核验结论（2026-08-22）：
//! - GroupCommitWal（分布式入口唯一 WAL）的 BatchPolicy 原为构建期 move 进
//!   后台线程——本轮原子化（BatchPolicyRuntime，循环每轮重读）后可热调。
//! - RaftLogStore::update_config 虽存在（raft_log.rs:270）但签名 `&mut self`，
//!   经 Arc 共享后不可达，且 Multi-Raft 每 shard 独立 store 无统一注册表——
//!   Raft 日志攒批不提供热调（诚实报告），后续需要时按 shard 注册表再做。
//!
//! 访问链：McpServer.db.shared_wal() → LocalSharedWal::inner() → GroupCommitWal。
//! 单机嵌入式（shared_wal=None）→ running=false 诚实报告。

use super::{err, ok};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

#[cfg(feature = "distributed")]
fn effective_policy(server: &McpServer) -> Option<crate::storage::wal::BatchPolicy> {
    server.db.shared_wal().and_then(|sw| {
        // LocalSharedWal 才有底层 GroupCommitWal；远程形态无本地攒批
        sw.as_local().map(|l| l.inner().effective_policy())
    })
}

#[cfg(feature = "distributed")]
fn tune_policy(
    server: &McpServer,
    max_batch: Option<usize>,
    max_wait_ms: Option<u64>,
    flush_bytes_threshold: Option<usize>,
    max_size: Option<u64>,
) -> bool {
    match server.db.shared_wal().and_then(|sw| sw.as_local()) {
        Some(local) => {
            local.inner().set_runtime_policy(
                max_batch,
                max_wait_ms,
                flush_bytes_threshold,
                max_size,
            );
            true
        }
        None => false,
    }
}

/// GET /api/wal
pub fn handle_get_wal(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    #[cfg(feature = "distributed")]
    {
        if let Some(p) = effective_policy(server) {
            let data = json!({
                "running": true,
                "max_batch": p.max_batch,
                "max_wait_ms": p.max_wait.as_millis() as u64,
                "flush_bytes_threshold": p.flush_bytes_threshold,
                "max_size": p.max_size,
                "notes": "group-commit batch params hot-swappable (A, next batch); raft-log per-shard batch not tunable at runtime (no shard registry)",
            });
            return Ok(json_response(StatusCode::OK, &ok(data)));
        }
    }
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "running": false,
            "message": "shared WAL not present (embedded/single-node mode without distributed entry)",
        })),
    ))
}

/// PUT /api/wal —— Body 字段全部可选：
/// { "max_batch"?, "max_wait_ms"?, "flush_bytes_threshold"?, "max_size"? }
///
/// 0 = 解除该字段覆盖回落基线（flush_bytes_threshold 除外——0 是合法值
/// "禁用字节触发"）。
pub async fn handle_put_wal<B>(
    req: hyper::Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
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

    let mut max_batch: Option<usize> = None;
    let mut max_wait_ms: Option<u64> = None;
    let mut flush_bytes: Option<usize> = None;
    let mut max_size: Option<u64> = None;

    for key in [
        "max_batch",
        "max_wait_ms",
        "flush_bytes_threshold",
        "max_size",
    ] {
        let Some(v) = body.get(key) else { continue };
        let Some(n) = v.as_u64() else {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("{key} must be a non-negative integer")),
            ));
        };
        match key {
            "max_batch" => {
                if n > usize::MAX as u64 {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &err("max_batch overflow"),
                    ));
                }
                max_batch = Some(n as usize);
            }
            "max_wait_ms" => max_wait_ms = Some(n),
            "flush_bytes_threshold" => {
                if n > usize::MAX as u64 {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &err("flush_bytes_threshold overflow"),
                    ));
                }
                flush_bytes = Some(n as usize);
            }
            "max_size" => max_size = Some(n),
            _ => unreachable!(),
        }
    }

    #[cfg(feature = "distributed")]
    {
        if tune_policy(server, max_batch, max_wait_ms, flush_bytes, max_size) {
            let p = effective_policy(server).map(|p| {
                json!({
                    "max_batch": p.max_batch,
                    "max_wait_ms": p.max_wait.as_millis() as u64,
                    "flush_bytes_threshold": p.flush_bytes_threshold,
                    "max_size": p.max_size,
                })
            });
            let data = json!({
                "policy": p,
                "message": "WAL batch policy updated (runtime override, next batch, reverts on restart)",
            });
            Ok(json_response(StatusCode::OK, &ok(data)))
        } else {
            Ok(json_response(
                StatusCode::CONFLICT,
                &err("shared WAL not present; nothing to tune"),
            ))
        }
    }
    #[cfg(not(feature = "distributed"))]
    {
        let _ = (server, max_batch, max_wait_ms, flush_bytes, max_size);
        Ok(json_response(
            StatusCode::CONFLICT,
            &err("distributed feature not compiled; WAL batch tuning unavailable"),
        ))
    }
}

#[cfg(test)]
mod wal_handler_tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn get_wal_returns_envelope() {
        let resp = handle_get_wal(&server()).expect("get wal");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }

    #[tokio::test]
    async fn put_wal_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("PUT")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_put_wal(req, &server()).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }
}
