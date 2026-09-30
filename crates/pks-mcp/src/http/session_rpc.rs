use super::*;
/// GET /dsqp — SSE 连接（服务端推送 notifications）
#[allow(dead_code)] // 路由已切换 http_dsqp::handle_dsqp_get_sse（收割改写遗留，保留参考实现）
pub(crate) async fn handle_dsqp_get_sse(
    req: Request<hyper::body::Incoming>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    // 验证 session 存在
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if !sessions.has(session_id) {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &json!({
                "error": "Session not found"
            }),
        ));
    }

    // 返回 SSE 心跳流（保持连接，后续可推送通知）
    Ok(sse_heartbeat_response())
}

/// DELETE /dsqp — 关闭 session
#[allow(dead_code)] // 路由已切换 http_dsqp::handle_dsqp_delete（收割改写遗留，保留参考实现）
pub(crate) async fn handle_dsqp_delete(
    req: Request<hyper::body::Incoming>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    sessions.remove(session_id);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "status": "closed" }),
    ))
}

/// 从 JSON-RPC body 提取 session_id（用于 auth 会话查找）。
///
/// 优先从 `params.session_id` 取，其次 `params.via.session_id`。
/// 批量请求取第一个元素的 session_id。
#[allow(dead_code)] // 会话提取已随 /dsqp 拆分在 http_dsqp 内联处理
pub(crate) fn extract_session_id(body_str: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body_str).ok()?;
    let obj = match v {
        serde_json::Value::Object(ref o) => o,
        serde_json::Value::Array(ref arr) => arr.first()?.as_object()?,
        _ => return None,
    };
    let params = obj.get("params")?.as_object()?;
    params
        .get("session_id")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or_else(|| {
            params
                .get("via")
                .and_then(|v| v.get("session_id"))
                .and_then(|v| v.as_str().map(|s| s.to_string()))
        })
}

/// 处理批量 JSON-RPC 请求
/// 批量原生 DSQP 处理（/dsqp batch：数组逐条直调 call_dsqp）。
///
/// 收割改写：旧实现逐条借 handle_raw（JSON-RPC 分发器）——原生 body 必
/// -32700，批量转发链路同款静默丢结果；且 JSON-RPC batch 规范语义（jsonrpc
/// 字段回显/notification 过滤）不是 /dsqp（原生 DSQP 协议）的职责，这里只做
/// 数组解包 + 数量上限 + 逐条业务分发，错误形状沿用 error 对象透传给调用方。
/// [`doc(hidden)`] pub：/dsqp batch 信封处理的 fuzz 面外暴露（铁律 17 方案 2，
/// ArtNode 先例）——业务调用方仍走 handle_request 内部路径。
#[doc(hidden)]
pub fn handle_batch(body_str: &str, server: &McpServer) -> serde_json::Value {
    let requests: Vec<serde_json::Value> = match serde_json::from_str(body_str) {
        Ok(arr) => arr,
        Err(e) => {
            return json!({
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
        }
    };

    if requests.is_empty() {
        return json!({
            "error": { "code": -32600, "message": "Invalid Request: batch array must not be empty" }
        });
    }

    // 检查批量请求数量上限
    if requests.len() > MAX_BATCH_COUNT {
        return json!({
            "error": { "code": -32603, "message": format!("Batch too large: {} requests (max {})", requests.len(), MAX_BATCH_COUNT) }
        });
    }

    let responses: Vec<serde_json::Value> = requests
        .iter()
        .map(|r| match server.call_dsqp(r) {
            Ok(text) => serde_json::from_str(&text)
                .unwrap_or_else(|_| json!({"error": "response deserialization failed"})),
            Err(e) => json!({ "error": { "code": -32000, "message": e } }),
        })
        .collect();

    serde_json::Value::Array(responses)
}

/// 从请求头提取 session_id，若不存在则创建新 session
pub(crate) fn extract_or_create_session<B>(req: &Request<B>, sessions: &SessionManager) -> String {
    if let Some(id) = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        && sessions.has(id)
    {
        return id.to_string();
    }
    sessions.create()
}

// ─── 分布式 LeaderRedirect：Follower 收到写请求时重定向到 Leader ───────────
//
// 遵循 [plans/分布式.md Phase 1b §6](file:///f:/datachain/pks-db/plans/分布式.md)。
// LeaderRedirectGuard 已在 distributed 模块实现，这里将其接入 HTTP 请求处理路径：
// 1. 解析请求 body 中的 DSQP operation（兼容单条 / 批量 / MCP tools/call）
// 2. 若为写操作且当前节点是 Follower，返回 307 Temporary Redirect
// 3. 读操作不重定向（Follower 可在 Lease 有效期内本地读）

/// 检查写请求是否需要重定向到 Leader
///
/// 返回 `Some(Response)` 表示应重定向（307 + Location header）；
/// 返回 `None` 表示当前节点可处理此请求。
///
/// 单节点模式 / Leader 节点 / 读请求 → 返回 None。
#[cfg(feature = "distributed")]
#[allow(dead_code)] // 调用方随 /dsqp 收割迁至 http_dsqp；保留 Leader 重定向接线入口待重新接线
pub(crate) fn check_leader_redirect(
    server: &McpServer,
    body_str: &str,
) -> Option<Response<Full<Bytes>>> {
    let rt = server.db.distributed.as_ref()?;

    // Leader 或单节点模式：无需重定向
    if rt.is_leader() {
        return None;
    }

    // 提取 DSQP operation 判断写/读
    // 无法判断时保守视为写（避免 Follower 误执行写操作破坏一致性）
    let is_write = extract_dsqp_operation(body_str)
        .map(|op| is_write_operation(&op))
        .unwrap_or(true);

    let leader_addr = rt.redirect_guard.check_redirect(is_write)?;

    // 构造 307 Temporary Redirect 响应
    let location = format!("http://{}", leader_addr);
    let body = Bytes::from(format!(
        r#"{{"error":"not_leader","leader":"{}","message":"Write requests must be sent to the Leader node"}}"#,
        leader_addr
    ));
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header("Location", location)
        .header("Content-Type", "application/json")
        .body(Full::new(body))
        .ok()
}

#[cfg(not(feature = "distributed"))]
#[allow(dead_code)]
pub(crate) fn check_leader_redirect(
    _server: &McpServer,
    _body_str: &str,
) -> Option<Response<Full<Bytes>>> {
    None
}

// ─── 2PC RPC：内部跨节点事务控制 ──────────────────────────────────────────────
//
// GrpcNodeClient 通过 DSQP JSON 将 2PC prepare/commit/rollback 转发到远程节点。
// 此处拦截 `_2pc_*` 内部操作，直接操作本地 StorageBackend 事务接口，
// 不走常规 DSQP 执行路径（避免递归 RPC + 操作级鉴权误拦截）。
//
// 请求格式（JSON）：
//   Prepare: {"operation": "_2pc_prepare", "txn_id": "...", "ops": [{"table": "...", "key": ..., "values_hex": "..."}]}
//   Commit:  {"operation": "_2pc_commit",  "txn_id": "..."}
//   Rollback:{"operation": "_2pc_rollback","txn_id": "..."}
//
// 响应格式：
//   Prepare: {"vote": "ack"} 或 {"vote": "nack"}
//   Commit/Rollback: {}（空对象表示成功）

#[cfg(feature = "distributed")]
pub(crate) fn handle_2pc_rpc(server: &McpServer, body_str: &str) -> Option<serde_json::Value> {
    let v: serde_json::Value = match serde_json::from_str(body_str) {
        Ok(v) => v,
        Err(_) => return None,
    };

    let op = v.get("operation")?.as_str()?;
    match op {
        "_2pc_prepare" => two_pc_prepare(server, &v),
        "_2pc_commit" => two_pc_commit(server, &v),
        "_2pc_rollback" => two_pc_rollback(server, &v),
        _ => None,
    }
}

// 通过 PksDb.storage() 拿到顶层 StorageBackend（分布式模式下即 RemoteShardBackend），
// 它已委托 begin/commit/rollback 到本地 backend。下列三个处理器各自取一次 storage。
#[cfg(feature = "distributed")]
pub(crate) fn two_pc_prepare(server: &McpServer, v: &serde_json::Value) -> Option<serde_json::Value> {
    let txn_id = v.get("txn_id")?.as_str()?.to_string();
    let storage = server.db.storage();
    match storage.begin(&txn_id) {
        Ok(_) => Some(json!({"vote": "ack"})),
        Err(e) => {
            tracing::warn!(txn_id = %txn_id, error = %e, "2PC prepare failed");
            Some(json!({"vote": "nack"}))
        }
    }
}

#[cfg(feature = "distributed")]
pub(crate) fn two_pc_commit(server: &McpServer, v: &serde_json::Value) -> Option<serde_json::Value> {
    let txn_id = v.get("txn_id")?.as_str()?.to_string();
    let storage = server.db.storage();
    match storage.commit(&txn_id) {
        Ok(()) => Some(json!({})),
        Err(e) => Some(json!({"error": e.to_string()})),
    }
}

#[cfg(feature = "distributed")]
pub(crate) fn two_pc_rollback(server: &McpServer, v: &serde_json::Value) -> Option<serde_json::Value> {
    let txn_id = v.get("txn_id")?.as_str()?.to_string();
    let storage = server.db.storage();
    match storage.rollback(&txn_id) {
        Ok(()) => Some(json!({})),
        Err(e) => Some(json!({"error": e.to_string()})),
    }
}

#[cfg(not(feature = "distributed"))]
pub(crate) fn handle_2pc_rpc(_server: &McpServer, _body_str: &str) -> Option<serde_json::Value> {
    None
}

/// 从 DSQP / MCP 请求 body 提取 operation 字段
///
/// 兼容三种格式：
/// - DSQP 单条：`{ "operation": "insert", ... }`
/// - DSQP 批量：`[{ "operation": "insert" }, ...]`（取首条）
/// - MCP tools/call：`{ "method": "tools/call", "params": { "arguments": { "operation": "insert" } } }`
#[cfg(feature = "distributed")]
#[allow(dead_code)] // check_leader_redirect 的判写助手（随其保留）
pub(crate) fn extract_dsqp_operation(body_str: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body_str).ok()?;

    // DSQP 单条
    if let Some(op) = v.get("operation").and_then(|o| o.as_str()) {
        return Some(op.to_string());
    }

    // MCP tools/call
    if v.get("method").and_then(|m| m.as_str()) == Some("tools/call")
        && let Some(op) = v
            .pointer("/params/arguments/operation")
            .and_then(|o| o.as_str())
    {
        return Some(op.to_string());
    }

    // DSQP 批量：取首条的 operation（批内若有写操作，整体按写处理）
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(op) = item.get("operation").and_then(|o| o.as_str()) {
                return Some(op.to_string());
            }
        }
    }

    None
}
// GET /dsqp/events/:subscription_id 的实现在 http_dsqp::handle_sse_events
//（D9 收口：本文件曾有一份完整但未路由的死代码副本，已并入 http_dsqp）。

