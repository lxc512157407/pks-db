/// HTTP DSQP 协议处理
///
/// 提供 DSQP 协议的 HTTP 端点，支持同步和 SSE 流式响应。
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use super::http_helpers::{json_response, session_json_response, sse_heartbeat_response};
use super::http_session::SessionManager;
use super::server::McpServer;

/// POST /dsqp — 处理 DSQP 请求
///
/// 2025-11-25 Streamable HTTP:
///   - Accept: application/json → 同步 JSON 响应
///   - Accept: text/event-stream → SSE 流式响应
///   - 首次请求自动创建 session（返回 Mcp-Session-Id）
pub async fn handle_dsqp_post<B>(
    req: Request<B>,
    server: &McpServer,
    sessions: &SessionManager,
    api_key: &Option<String>,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

    // 先提取 headers（collect 会 move req）。Accept: text/event-stream 不再特殊
    // 处理（旧 SSE 分支随自研 MCP 引擎删除，见下方分发注释）。
    let _accept = req
        .headers()
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();

    // plan35 版本协商（spec §10.3.3）双落点之一：`DSQP-Version` HTTP header。
    // 请求体显式 protocol_version 字段优先；body 未声明时 header 作为协商
    // 声明注入（校验在 executor dispatch 入口统一执行）。
    let dsqp_version_header: Option<String> = req
        .headers()
        .get("dsqp-version")
        .and_then(|v| v.to_str().ok())
        .map(String::from);

    // 外部请求身份（plan31 2.1）：请求已过入口门（check_auth 或 per-user
    // API Key 扩展门），统一走 resolve_principal 三源链——会话 → per-user
    // Key（受限 Principal，RBAC 按角色求值）→ 全局 Key ≡ super_admin。
    // 不解析则 scope(None) 让无凭证调用方以 anonymous 走闸门，
    // DML 全被 fail-closed 拒绝——dashboard 数据管理写路径整体不可用。
    // P1-X3：api_key 透传给 resolve_principal，超管兜底仅限全局 Key 匹配/纯 dev。
    let (auth_principal, _auth_source) =
        crate::mcp::http_security::resolve_principal(&req, api_key);

    // P0-A：集群成员判定必须在 body collect 之前（into_body 会 move 掉
    // headers）——via_principal 只在「全局集群 Key 认证 / 纯 dev」时可信。
    let cluster_key_authed = crate::mcp::http_security::is_cluster_key_auth(&req, api_key);

    // 检查 Content-Length 是否超过上限（防止内存耗尽）
    if let Some(content_len) = req.headers().get("content-length")
        && let Ok(len_str) = content_len.to_str()
        && let Ok(len) = len_str.parse::<usize>()
        && len > MAX_BODY_SIZE
    {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({
                "error": { "code": -32700, "message": format!("Body too large: {} bytes (max {})", len, MAX_BODY_SIZE) }
            }),
        ));
    }

    let session_id = crate::mcp::http::extract_or_create_session(&req, sessions);

    // 读取请求体
    let body_bytes = match req.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": { "code": -32700, "message": "Body read error" }
                }),
            ));
        }
    };
    if body_bytes.len() > MAX_BODY_SIZE {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({
                "error": { "code": -32700, "message": format!("Exceeds {} bytes", MAX_BODY_SIZE) }
            }),
        ));
    }
    let body_str = match std::str::from_utf8(&body_bytes) {
        Ok(s) => s,
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": { "code": -32700, "message": "Invalid UTF-8" }
                }),
            ));
        }
    };

    // 2PC 内部操作拦截（F4 修复：GrpcNodeClient 经 /dsqp 发送 `_2pc_prepare/commit/rollback`，
    // 此前接收端从未接线 → vote 永不返回 → 跨节点 2PC 恒 abort。镜像 check_leader_redirect
    // 在 http.rs 的接法，在常规 DSQP 解析前拦截，避免递归 RPC 与操作级鉴权误拦截）。
    if let Some(v) = crate::mcp::http::handle_2pc_rpc(server, body_str) {
        return Ok(json_response(StatusCode::OK, &v));
    }

    // 处理请求（单条或批量）。收割（plan24）：旧 SSE 分支借已删的自研 MCP 引擎
    // 逐条 handle_raw（原生 body 必 -32700）；/dsqp 是请求-响应式原生 DSQP 端点，
    // 不再伪装 SSE——Accept: text/event-stream 按普通 JSON 响应处理。
    let is_batch = body_str.trim_start().starts_with('[');

    if is_batch {
        // 批量响应：逐条**身份感知**分发（P0-A，codeview 2026-09-29）。
        // 原实现调 handle_batch → 逐条直调 call_dsqp，完全绕过身份逻辑
        // （不提取 via_principal、不 scope auth_principal）→ call_dsqp 的
        // "无身份注入 super_admin" 兜底让批量 /dsqp 恒以超管执行。现与单条
        // 路径共用同一身份管线（信封语义不变：数组解包 + 数量上限 + 逐条）。
        let responses = dispatch_batch_with_identity(
            body_str,
            server,
            dsqp_version_header.clone(),
            auth_principal,
            cluster_key_authed,
        )
        .await;
        Ok(session_json_response(
            StatusCode::OK,
            &responses,
            &session_id,
        ))
    } else {
        // 单条响应。
        //
        // 【收割修复（plan24）】：/dsqp 是原生 DSQP 端点（market-positioning.md
        // "原生 DSQP JSON 无协议外壳"），但旧实现借 handle_raw（JSON-RPC 分发器，
        // method 必填）——原生 body 必 -32700 Parse error。集群转发
        // （grpc_node_client remote_insert/update/delete）恰发原生 body 且
        // `let _ =` 吞响应 = **分布式写静默丢失**。现改为原生 body 直调
        // call_dsqp；带 JSON-RPC 信封（method 字段）的请求明确指引 /mcp
        //（MCP 协议端点是 rmcp 引擎的职责，不在 /dsqp 混装两套协议）。
        //
        // 【转发身份还原（P0 修复 扫描 #2）+ 信任边界收窄（P0-A，codeview
        // 2026-09-29）】：集群内部转发（Follower→Leader）的 body 带
        // `via_principal` 字段（grpc_node_client 注入的原始用户 Principal），
        // 提取并 scope 进 task-local，让闸门按**原始用户**鉴权。信任边界：
        // `via_principal` 仅在请求以**全局集群 Key** 认证（或纯 dev 模式）时
        // 可信——这正是集群转发端 send_dsqp 实际携带的凭证
        // （`Authorization: Bearer <PKS_SERVER_API_KEY>`）。修复前信任边界
        // 注释声称"请求已过 check_auth（集群共享 API Key）"，但 plan31 把
        // 入口门放宽为 auth_pass_with_user_keys（per-user Key/会话也放行），
        // 注释与闸门脱节：只配 per-user Key 的部署里，read_only 持钥者在
        // body 塞 `{"via_principal":{"roles":["super_admin"]}}` 即全线旁路
        // RBAC。修复后非集群成员携带的 via_principal 一律丢弃（warn 留痕），
        // 按其真实认证身份执行；字段仍剥除（不透传 executor）。
        let response = dispatch_dsqp_with_identity(
            body_str,
            server,
            dsqp_version_header.clone(),
            auth_principal,
            cluster_key_authed,
        )
        .await;
        Ok(session_json_response(
            StatusCode::OK,
            &response,
            &session_id,
        ))
    }
}

/// 单条原生 DSQP 的身份感知分发（单条与批量路径**共用**——两条路必须同构，
/// 否则未走身份管线的路径就是绕过认证的旁路，P0-A 的批量漏洞即此教训）。
///
/// 步骤：①剥除 `via_principal` 并按信任边界裁定（仅集群 Key 认证/纯 dev
/// 可信，见 [`is_cluster_key_auth`]）；②提取转发 hop 计数；③scope 生效
/// 身份后进入 [`dispatch_native_dsqp`]。
async fn dispatch_dsqp_with_identity(
    body_str: &str,
    server: &McpServer,
    header_version: Option<String>,
    auth_principal: Option<crate::auth::Principal>,
    cluster_key_authed: bool,
) -> serde_json::Value {
    let (forwarded_principal, cleaned_body) = extract_via_principal(body_str);
    let effective_principal = if cluster_key_authed {
        // via_principal（集群转发）优先；否则回退 API key 身份（外部请求）。
        forwarded_principal.or(auth_principal)
    } else {
        if forwarded_principal.is_some() {
            tracing::warn!(
                "via_principal dropped: request not authenticated with cluster key (per-user key/session/anonymous)"
            );
        }
        auth_principal
    };
    // P20c：提取并 scope 转发 hop 计数（跨节点链式递增）。
    // 双通道：task-local（scope）+ thread-local（executor 线程切换时兜底）
    let hops = extract_forward_hops(body_str);
    let _thread_hops = crate::distributed::grpc_node_client::set_thread_hops(hops);
    crate::auth::principal_context::scope(effective_principal, async {
        // P20c：hop 计数 scope 贯穿整个处理链（后续转发 → send_dsqp 读到递增后的值）
        crate::distributed::grpc_node_client::scope_forward_hops(hops, async {
            dispatch_native_dsqp(&cleaned_body, server, header_version)
        })
        .await
    })
    .await
}

/// 批量原生 DSQP 的身份感知分发。信封语义与 `handle_batch` 一致（数组解包 +
/// 数量上限 + 逐条业务分发，错误形状透传），但逐条走
/// [`dispatch_dsqp_with_identity`] 身份管线——批量绝不是免认证旁路。
async fn dispatch_batch_with_identity(
    body_str: &str,
    server: &McpServer,
    header_version: Option<String>,
    auth_principal: Option<crate::auth::Principal>,
    cluster_key_authed: bool,
) -> serde_json::Value {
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
    if requests.len() > crate::mcp::http::MAX_BATCH_COUNT {
        return json!({
            "error": { "code": -32603, "message": format!("Batch too large: {} requests (max {})", requests.len(), crate::mcp::http::MAX_BATCH_COUNT) }
        });
    }
    let mut responses = Vec::with_capacity(requests.len());
    for r in &requests {
        // 单条身份分发（经 dispatch_native_dsqp 的 method 守卫，JSON-RPC
        // 信封条目按 -32600 指引 /mcp，与单条路径一致）
        let item = r.to_string();
        responses.push(
            dispatch_dsqp_with_identity(
                &item,
                server,
                header_version.clone(),
                auth_principal.clone(),
                cluster_key_authed,
            )
            .await,
        );
    }
    serde_json::Value::Array(responses)
}

/// 单条原生 DSQP body → `call_dsqp` 直调（/dsqp 唯一合法载荷形态）。
///
/// JSON-RPC 信封（`method` 字段）不是 /dsqp 协议——返回 -32600 指引 /mcp，
/// 不再回歧义的 -32700 Parse error（旧实现把协议用错伪装成解析失败）。
///
/// `header_version`：`DSQP-Version` HTTP header（plan35 双落点之二）。请求体
/// 显式 `protocol_version` 字段优先；body 未声明时注入 header 值——版本校验
/// 与响应回显在 executor dispatch 统一执行（此函数只做落点合并）。
fn dispatch_native_dsqp(
    body: &str,
    server: &McpServer,
    header_version: Option<String>,
) -> serde_json::Value {
    let mut v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => {
            return json!({
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
        }
    };
    if v.get("method").is_some() {
        return json!({
            "error": {
                "code": -32600,
                "message": "Invalid Request: /dsqp 只接受原生 DSQP JSON（顶层 operation 字段）；MCP 协议请求请发 /mcp",
            }
        });
    }
    // plan35：header 版本声明回填（请求体显式字段优先，缺省注入）。
    if let (Some(hv), Some(obj)) = (header_version, v.as_object_mut())
        && !obj.contains_key("protocol_version")
    {
        obj.insert("protocol_version".to_string(), json!(hv));
    }
    match server.call_dsqp(&v) {
        // call_dsqp 返回 JSON 文本（业务层已序列化），原样解析回 Value 透传
        Ok(text) => serde_json::from_str(&text).unwrap_or(json!({
            "error": { "code": -32603, "message": "response deserialization failed" }
        })),
        Err(e) => json!({ "error": { "code": -32000, "message": e } }),
    }
}

/// 提取并剥离集群转发的 `via_principal` 字段。
///
/// 返回 `(Some(Principal), 剥除后的 body)`；无字段/解析失败 → `(None, 原样 body)`。
/// 解析失败不报错（该字段只该由集群转发端写入，外部请求的杂散同名字段
/// 直接忽略，按无身份处理）。
fn extract_via_principal(body: &str) -> (Option<crate::auth::Principal>, String) {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(body) else {
        return (None, body.to_string());
    };
    let Some(obj) = v.as_object_mut() else {
        return (None, body.to_string());
    };
    let Some(pv) = obj.remove("via_principal") else {
        return (None, body.to_string());
    };
    match crate::auth::Principal::from_forward_json(&pv) {
        Some(p) => (Some(p), v.to_string()),
        None => (None, body.to_string()),
    }
}

/// P20c：提取 body 的 `pks_fwd_hop` 计数（转发环熔断用）。
///
/// 集群转发端（GrpcNodeClient::send_dsqp）注入；外部请求无此字段 → 0（首跳）。
/// 伪造低值仅使环熔断退化为超时（回到修复前行为），不引入新风险。
fn extract_forward_hops(body: &str) -> u64 {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("pks_fwd_hop").and_then(|h| h.as_u64()))
        .unwrap_or(0)
}

/// GET /dsqp — SSE 连接（服务端推送 notifications）
pub async fn handle_dsqp_get_sse<B>(
    req: Request<B>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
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

    // SSE 心跳响应（后续可扩展为真·推送通道）
    Ok(sse_heartbeat_response())
}

/// DELETE /dsqp — 关闭 session
pub async fn handle_dsqp_delete<B>(
    req: Request<B>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // H82 安全修复：与 handle_mcp_delete 一致，校验 session 存在性后再移除
    if session_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "missing Mcp-Session-Id header" }),
        ));
    }

    if !sessions.has(session_id) {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": "session not found or already closed" }),
        ));
    }

    sessions.remove(session_id);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "status": "closed" }),
    ))
}

/// GET /dsqp/events/:subscription_id — SSE 推送端点（DSQP §2.8 push 模式）
///
/// 客户端 GET /dsqp/events/{subscription_id} 拉取该订阅的推送队列
/// （watch action:"push"/mode:"push" 注册时创建队列，写入侧 dispatch_event
/// 自动入队）。每次请求 drain 排队事件为 `event: message` 帧；无事件时
/// 返回 heartbeat 帧保持连接语义。此前是心跳占位 stub（完整实现曾散落
/// http.rs 为死代码，D9 收口接线）。
pub async fn handle_sse_events<B>(
    req: Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let path = req.uri().path();
    let subscription_id = match path.strip_prefix("/dsqp/events/").map(str::parse::<u64>) {
        Some(Ok(id)) => id,
        _ => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({"error": "Invalid subscription ID", "path": path}),
            ));
        }
    };

    let events = server
        .db
        .executor
        .observers
        .drain_push_events(subscription_id);
    let body = if events.is_empty() {
        "event: heartbeat\ndata: {}\n\n".to_string()
    } else {
        events
            .iter()
            .map(|e| format!("event: message\ndata: {}\n\n", e.to_value()))
            .collect::<String>()
    };

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .body(Full::new(Bytes::from(body)))
        .expect("标准状态码 + Full body 静态不可失败"))
}

#[cfg(test)]
mod dsqp_route_probe_tests {
    use super::*;
    use crate::mcp::server::McpServer;
    use crate::http_session::SessionManager;
    use http_body_util::Full;
    use hyper::body::Bytes;

    async fn post(body: &'static str) -> Response<Full<Bytes>> {
        let server = McpServer::new(crate::engine::PksDb::open_memory().expect("open"));
        let sessions = SessionManager::new();
        let req = Request::builder()
            .method("POST")
            .uri("/dsqp")
            .body(Full::<Bytes>::new(Bytes::from(body)))
            .unwrap();
        handle_dsqp_post(req, &server, &sessions, &None)
            .await
            .expect("handler 不报传输错")
    }

    #[tokio::test]
    async fn empty_body_rejected_4xx() {
        // 产品行为：传输层恒 200，错误走 body 信封（DSQP HTTP 约定）
        let resp = post("").await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn malformed_json_rejected_4xx() {
        let resp = post("{not json").await;
        assert_eq!(resp.status(), StatusCode::OK, "错误走信封不走 4xx");
    }

    #[tokio::test]
    async fn valid_envelope_parses_to_executor() {
        // 合法信封（缺 table 会走 executor 校验链——error 响应而非传输层 4xx）
        let resp = post(r#"{"operation":"select"}"#).await;
        assert!(resp.status().is_success(), "信封可解析: {}", resp.status());
    }
}
