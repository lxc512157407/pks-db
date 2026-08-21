//! Plan 24 P0 Spike 冒烟：rmcp 3.1.4 in-process 全链路（验证项 2 + 3）。
//!
//! 模式与 rmcp 官方 tests/test_close_connection.rs 相同：
//! `tokio::io::duplex` + `ServiceExt::serve` 双端。
//!
//! 验证项 2：PksRmcpHandler 挂 serve_server → rmcp 客户端 initialize →
//! tools/list（与自研 registry 数量一致）→ tools/call dsqp_execute 真实执行。
//! 验证项 3：旧客户端互操作。rmcp 客户端 serve() 默认 Initialize 模式、以
//! LATEST=V_2025_11_25 发起；服务端协商层（service/server.rs negotiate_protocol_version）
//! 对支持列表内的请求版本原样回显——断言协商结果就是 2025-11-25。
//! handler 里写死的 V_2026_07_28 仅作不支持版本的 fallback，不参与此路径。
//! modern_2026_07_28_discover 则用 ClientLifecycleMode::Auto 走 server/discover
//! 新生命周期，断言协商出 2026-07-28（Plan 24 的目标版本路径）。
//!
//! 仅 --features mcp-sdk 时编译（rmcp 引擎门控）。

#![cfg(feature = "mcp-sdk")]

use pks_db::auth::principal::Principal;
use pks_db::engine::{PksDb, PksDbBuilder};
use pks_db::mcp::server::McpServer;
use rmcp::model::{CallToolRequestParams, ProtocolVersion};
use rmcp::{ClientHandler, ClientLifecycleMode, ClientServiceExt, ServiceExt};
use std::sync::Arc;

struct NullClientHandler;

impl ClientHandler for NullClientHandler {}

fn make_db() -> PksDb {
    PksDbBuilder::memory().build().expect("memory db")
}

#[tokio::test]
async fn rmcp_full_roundtrip_initialize_list_call() {
    let db = make_db();
    // super_admin 身份构造：DML 走真实 RBAC（anonymous 被 fail-closed 拒绝，
    // dispatch_guard.rs:131）。生产路径身份由 HTTP 边界认证后传入 handler
    // （旧 /mcp 同款语义）；rmcp worker task 内注入 task-local（见引擎注释）。
    let server_handler = pks_db::mcp::server::rmcp_engine::PksRmcpHandler::with_principal(
        Arc::new(McpServer::new(db)),
        Principal::super_admin("rmcp-smoke"),
    );

    let (server_transport, client_transport) = tokio::io::duplex(64 * 1024);
    let server_task = tokio::spawn(async move {
        let server = server_handler
            .serve(server_transport)
            .await
            .expect("server init");
        server.waiting().await.expect("server waiting")
    });

    // rmcp 客户端握手：默认 Initialize 模式，以 LATEST=V_2025_11_25 发起 initialize。
    let client = NullClientHandler.serve(client_transport).await.expect("client init");

    // 验证项 3 锚点：握手成功 + 服务端身份正确 + 协商版本原样回显 2025-11-25
    // （旧客户端不被强制升级；handler 写死的 V_2026_07_28 仅是 fallback）。
    let peer_info = client.peer_info().expect("peer info after initialize");
    assert_eq!(peer_info.server_info.as_ref().expect("server_info").name, "pks-db");
    assert_eq!(
        peer_info.protocol_version,
        ProtocolVersion::V_2025_11_25,
        "旧客户端(2025-11-25)协商必须原样回显，不能强制升级到 2026-07-28"
    );

    // Wave C：capabilities 只声明真实实现（撒谎修正）+ DSQP 扩展挂官方
    // extensions 字段（SEP-1724），settings 与旧引擎 initialize 平铺字段
    // 同源（registry::dsqp_extension_settings 单一事实源）。
    let caps = &peer_info.capabilities;
    assert!(caps.tools.is_some(), "tools 必须声明（本引擎唯一实现族）");
    assert!(
        caps.logging.is_none() && caps.resources.is_none() && caps.prompts.is_none(),
        "logging/resources/prompts 未实现不得声明（撒谎修正回归锚）: {caps:?}"
    );
    let extensions = caps
        .extensions
        .as_ref()
        .expect("extensions 必须挂载（dsqp 能力合法归宿）");
    let dsqp = extensions
        .get(pks_db::mcp::server::registry::DSQP_EXTENSION_ID)
        .expect("extensions 必须含 io.pksdb/dsqp");
    assert_eq!(dsqp.get("version"), Some(&serde_json::json!("1.5")));
    let ops = dsqp
        .get("supported_operations")
        .and_then(|v| v.as_array())
        .expect("supported_operations 数组");
    assert!(!ops.is_empty(), "operations 非空（DsqpOperation 派生）");
    let features = dsqp
        .get("features")
        .and_then(|v| v.as_array())
        .expect("features 数组");
    assert!(!features.is_empty(), "features 非空");

    // 验证项 2a：tools/list 与自研 registry 单一事实源数量一致。
    let tools_result = client
        .peer()
        .list_tools(None)
        .await
        .expect("tools/list");
    let registry_count = pks_db::mcp::server::registry::mcp_tools().len();
    assert_eq!(tools_result.tools.len(), registry_count);
    assert!(
        tools_result.tools.iter().any(|t| t.name.as_ref() == "dsqp_execute"),
        "dsqp_execute 必须在 tools/list 里"
    );

    // 验证项 2b：tools/call create_table + dsqp_execute 真实执行（完整 DSQP 链路）。
    // call_dsqp 直接吃 args（operation 在顶层），无 request 包装。
    let mut create_table_params = CallToolRequestParams::new("create_table");
    create_table_params.arguments = Some(
        serde_json::json!({
            "table_name": "smoke_t",
            "fields": [
                {"name": "id", "field_type": "string", "primary_key": true},
                {"name": "name", "field_type": "string"}
            ]
        })
        .as_object()
        .expect("object")
        .clone(),
    );
    let create = client
        .peer()
        .call_tool(create_table_params)
        .await
        .expect("tools/call create_table");
    assert!(
        !create.is_error.unwrap_or(false),
        "建表不应报错: {:?}",
        create.content
    );

    let insert_args = serde_json::json!({
        "operation": "insert",
        "table": "smoke_t",
        "data": {"id": "a1", "name": "alice"},
        "mode": "create"
    });
    let mut params = CallToolRequestParams::new("dsqp_execute");
    params.arguments = Some(insert_args.as_object().expect("object").clone());
    let call = client.peer().call_tool(params).await.expect("tools/call dsqp_execute");

    // 业务返回对齐 2025-11-25 语义：content 数组 + isError 缺省 false
    assert!(
        !call.is_error.unwrap_or(false),
        "插入不应报错: {:?}",
        call.content
    );

    // 回读验证：insert 真实落库（穿完 rmcp 协议层 + DSQP 翻译 + PAX 存储全链路）。
    let query_args = serde_json::json!({
        "operation": "query",
        "table": "smoke_t",
        "filters": {"id": "a1"}
    });
    let mut q_params = CallToolRequestParams::new("dsqp_execute");
    q_params.arguments = Some(query_args.as_object().expect("object").clone());
    let query = client.peer().call_tool(q_params).await.expect("tools/call query");
    assert!(!query.is_error.unwrap_or(false), "查询不应报错: {:?}", query.content);
    let text = query
        .content
        .first()
        .map(|c| match c {
            rmcp::model::ContentBlock::Text(t) => t.text.clone(),
            _ => String::new(),
        })
        .unwrap_or_default();
    assert!(text.contains("alice"), "回读必须含插入的行: {}", text);

    client.cancel().await.expect("cancel client");
    server_task.await.expect("server task join");
}

#[test]
fn protocol_version_constants_anchor() {
    // 锚定 rmcp 3.1.4 的协议常量：升级/换版本时这里先红。
    assert_eq!(rmcp::model::ProtocolVersion::V_2026_07_28.as_str(), "2026-07-28");
    assert_eq!(rmcp::model::ProtocolVersion::V_2025_11_25.as_str(), "2025-11-25");
}

// （双引擎延迟 baseline 已随旧引擎收割删除——对比对象不复存在；
//  rmcp 单侧 sanity 断言保留在 roundtrip 测试）
#[tokio::test]
async fn modern_2026_07_28_discover_negotiation() {
    let db = make_db();
    let server_handler =
        pks_db::mcp::server::rmcp_engine::PksRmcpHandler::new(Arc::new(McpServer::new(db)));

    let (server_transport, client_transport) = tokio::io::duplex(64 * 1024);
    let server_task = tokio::spawn(async move {
        let server = server_handler
            .serve(server_transport)
            .await
            .expect("server init");
        server.waiting().await.expect("server waiting")
    });

    let client = NullClientHandler
        .serve_with_lifecycle(
            client_transport,
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: None,
            },
        )
        .await
        .expect("client discover init");

    let peer_info = client.peer_info().expect("peer info after discover");
    assert_eq!(
        peer_info.protocol_version,
        ProtocolVersion::V_2026_07_28,
        "discover 新生命周期必须协商出 2026-07-28"
    );

    client.cancel().await.expect("cancel client");
    server_task.await.expect("server task join");
}

/// Wave B：ToolRouter 工具元数据与 registry 单一事实源字段级等价。
///
/// rmcp 引擎的工具 attr 构造自 `registry::mcp_tools()`（无复制），本测试把
/// 「同源」固化为断言：name 集合 / description / inputSchema 三字段全等——
/// 双轨期内若有人绕过 registry 在 rmcp 侧手改工具定义，这里先红。
#[tokio::test]
async fn wave_b_tools_metadata_matches_registry() {
    let server = Arc::new(McpServer::new(make_db()));
    let handler = pks_db::mcp::server::rmcp_engine::PksRmcpHandler::with_principal(
        server,
        Principal::super_admin("wave-b"),
    );
    let (st, ct) = tokio::io::duplex(64 * 1024);
    let server_task = tokio::spawn(async move {
        let s = handler.serve(st).await.expect("server init");
        s.waiting().await.expect("server waiting")
    });
    let client = NullClientHandler.serve(ct).await.expect("client init");

    let listed = client.peer().list_tools(None).await.expect("tools/list");
    let registry = pks_db::mcp::server::registry::mcp_tools();

    // name 集合相等（顺序不比：rmcp list_all 按名排序）
    let mut listed_names: Vec<String> =
        listed.tools.iter().map(|t| t.name.to_string()).collect();
    let mut registry_names: Vec<String> = registry
        .iter()
        .map(|t| t["name"].as_str().expect("name").to_string())
        .collect();
    listed_names.sort();
    registry_names.sort();
    assert_eq!(listed_names, registry_names, "工具 name 集合必须与 registry 一致");

    // 逐工具 description + inputSchema 全等
    for reg in &registry {
        let name = reg["name"].as_str().expect("name");
        let tool = listed
            .tools
            .iter()
            .find(|t| t.name.as_ref() == name)
            .unwrap_or_else(|| panic!("tools/list 缺 {name}"));
        assert_eq!(
            tool.description.as_deref(),
            reg["description"].as_str(),
            "{name} description 必须与 registry 逐字一致"
        );
        let listed_schema = serde_json::to_value(&*tool.input_schema).expect("schema 序列化");
        assert_eq!(
            listed_schema, reg["inputSchema"],
            "{name} inputSchema 必须与 registry 全等"
        );
    }

    client.cancel().await.expect("cancel");
    server_task.await.expect("join");
}

// ══════════════════════════════════════════════════════════════════════════
// Plan 24 Wave A：身份接线（/mcp/v2 旁路认证 → handler 身份 → RBAC）
// ══════════════════════════════════════════════════════════════════════════

fn first_text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .first()
        .map(|c| match c {
            rmcp::model::ContentBlock::Text(t) => t.text.clone(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// 身份接线核心断言：身份随 handler 进入 worker task，RBAC 按真实身份裁决。
///
/// - 对照组：`PksRmcpHandler::new`（principal=None=anonymous）→ DML 被
///   dispatch_guard fail-closed 拒绝——旁路漏接身份不会静默放行。
/// - API Key 形态：`with_identity(super_admin, None)`（http.rs 旁路 API Key
///   分支构造的等价物，principal.rs:66 等价关系）→ 同库建表/插入/回读全通。
#[tokio::test]
async fn identity_wiring_anonymous_denied_api_key_dml_succeeds() {
    use rmcp::model::CallToolRequestParams;

    let server = Arc::new(McpServer::new(make_db()));

    // ── 对照组：anonymous handler ──
    let anon = pks_db::mcp::server::rmcp_engine::PksRmcpHandler::new(Arc::clone(&server));
    let (st, ct) = tokio::io::duplex(64 * 1024);
    let anon_task = tokio::spawn(async move {
        let s = anon.serve(st).await.expect("anon server init");
        s.waiting().await.expect("anon server waiting")
    });
    let anon_client = NullClientHandler.serve(ct).await.expect("anon client init");

    // ── API Key 形态：with_identity(super_admin) ──
    let admin = pks_db::mcp::server::rmcp_engine::PksRmcpHandler::with_identity(
        Arc::clone(&server),
        Principal::super_admin("api-key-holder"),
        None,
    );
    let (st2, ct2) = tokio::io::duplex(64 * 1024);
    let admin_task = tokio::spawn(async move {
        let s = admin.serve(st2).await.expect("admin server init");
        s.waiting().await.expect("admin server waiting")
    });
    let admin_client = NullClientHandler.serve(ct2).await.expect("admin client init");

    // admin 建表 + 插入
    let mut create = CallToolRequestParams::new("create_table");
    create.arguments = Some(
        serde_json::json!({
            "table_name": "idt",
            "fields": [
                {"name": "id", "field_type": "string", "primary_key": true},
                {"name": "name", "field_type": "string"}
            ]
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    let r = admin_client.peer().call_tool(create).await.expect("create");
    assert!(!r.is_error.unwrap_or(false), "super_admin 建表: {}", first_text(&r));
    let mut ins = CallToolRequestParams::new("dsqp_execute");
    ins.arguments = Some(
        serde_json::json!({
            "operation": "insert", "table": "idt",
            "data": {"id": "a1", "name": "alice"}, "mode": "create"
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    let r = admin_client.peer().call_tool(ins).await.expect("insert");
    assert!(
        !r.is_error.unwrap_or(false),
        "身份接线后 DML 不应再是 anonymous 被拒: {}",
        first_text(&r)
    );

    // anonymous 对同一表插入 → RBAC fail-closed（dispatch_guard.rs:131）
    let mut ins2 = CallToolRequestParams::new("dsqp_execute");
    ins2.arguments = Some(
        serde_json::json!({
            "operation": "insert", "table": "idt",
            "data": {"id": "a2", "name": "bob"}, "mode": "create"
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    let r = anon_client.peer().call_tool(ins2).await.expect("anon insert call");
    assert!(
        r.is_error.unwrap_or(false),
        "无身份（anonymous）DML 必须被拒绝——fail-closed 是接线缺陷的最后防线"
    );
    assert!(
        first_text(&r).contains("anonymous"),
        "拒绝原因应指向 anonymous: {}",
        first_text(&r)
    );

    // admin 回读
    let mut q = CallToolRequestParams::new("dsqp_execute");
    q.arguments = Some(
        serde_json::json!({"operation": "query", "table": "idt", "filters": {"id": "a1"}})
            .as_object()
            .unwrap()
            .clone(),
    );
    let r = admin_client.peer().call_tool(q).await.expect("query");
    assert!(!r.is_error.unwrap_or(false), "回读: {}", first_text(&r));
    assert!(first_text(&r).contains("alice"), "回读含 alice: {}", first_text(&r));

    anon_client.cancel().await.expect("cancel anon");
    admin_client.cancel().await.expect("cancel admin");
    anon_task.await.expect("join anon");
    admin_task.await.expect("join admin");
}

/// `serve_rmcp_request` 生产形态（http.rs /mcp/v2 旁路的直接下游）：
/// 真实 hyper Request → StreamableHttpService；initialize 下发 Mcp-Session-Id，
/// 后续请求带该 id、经**不同 service 实例**（每请求新造）续用同一会话——
/// 证明会话状态全在共享 LocalSessionManager（免全局 Mutex 的根据）。
#[tokio::test]
async fn serve_rmcp_request_http_shape_session_reuse() {
    use http_body_util::BodyExt;
    use hyper::body::Bytes;
    use pks_db::mcp::server::rmcp_engine::{serve_rmcp_request, shared_session_manager};

    fn mcp_post(body: &str, session: Option<&str>) -> hyper::Request<http_body_util::Full<Bytes>> {
        // Host 头是 HTTP/1.1 必需（rmcp 走 http::ExtHttpRequest 校验）；
        // 生产路径由 hyper 服务端自动注入，测试手工构造需自带
        let mut b = hyper::Request::post("/mcp/v2")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(s) = session {
            b = b.header("mcp-session-id", s);
        }
        b.body(http_body_util::Full::new(Bytes::from(body.to_string())))
            .expect("build request")
    }

    type BoxResp = hyper::Response<
        http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>,
    >;

    async fn body_text(resp: BoxResp) -> String {
        let bytes = resp.collect().await.expect("read body").to_bytes();
        String::from_utf8_lossy(&bytes).to_string()
    }

    /// 占位：诊断信息集中在 body 文本（rmcp 400 响应 body 含原因）
    fn resp_headers_dbg(_body: &str) -> String {
        String::new()
    }

    /// 兼容 JSON 直返与 SSE data: 帧（Accept 双格式时服务端任选其一）。
    /// SSE 流可能含空帧/心跳帧——跳过非 `{` 开头的帧取第一条业务 JSON。
    fn json_payload(body: &str) -> serde_json::Value {
        let trimmed = body.trim_start();
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed).expect("JSON body");
        }
        for line in body.lines() {
            if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim_start();
                if data.starts_with('{') {
                    if let Ok(v) = serde_json::from_str(data) {
                        return v;
                    }
                }
            }
        }
        panic!("无法从响应解析 JSON（既非 JSON 直返也无可解析 SSE data 帧）: {body}")
    }

    let server = Arc::new(McpServer::new(make_db()));
    let sessions = shared_session_manager();
    let principal = Principal::super_admin("api-key-holder");

    // ① initialize → 断言 Mcp-Session-Id 下发 + 协议版本原样回显
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"id-test","version":"0.0.1"}}}"#;
    let resp = serve_rmcp_request(
        mcp_post(init, None),
        Arc::clone(&server),
        Arc::clone(&sessions),
        principal.clone(),
        None,
    )
    .await;
    let status = resp.status();
    let session_id = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let body = body_text(resp).await;
    assert!(
        status.is_success(),
        "initialize: {} headers={:?} body={}",
        status,
        resp_headers_dbg(&body),
        body
    );
    let session_id = session_id.expect("initialize 必须下发 Mcp-Session-Id");
    let init_resp = json_payload(&body);
    assert_eq!(
        init_resp["result"]["protocolVersion"], "2025-11-25",
        "HTTP 形态同样回显旧客户端版本: {body}"
    );

    // ② initialized 通知（带 session）
    let notif = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let resp = serve_rmcp_request(
        mcp_post(notif, Some(&session_id)),
        Arc::clone(&server),
        Arc::clone(&sessions),
        principal.clone(),
        None,
    )
    .await;
    assert!(resp.status().is_success(), "initialized 通知: {}", resp.status());
    drop(body_text(resp).await);

    // ③ tools/call 建表 + 插入（带 session，service 每请求新造——同一 manager 续会话）
    let create = serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "create_table", "arguments": {
            "table_name": "sess_t",
            "fields": [
                {"name": "id", "field_type": "string", "primary_key": true},
                {"name": "v", "field_type": "string"}
            ]
        }}
    })
    .to_string();
    let resp = serve_rmcp_request(
        mcp_post(&create, Some(&session_id)),
        Arc::clone(&server),
        Arc::clone(&sessions),
        principal.clone(),
        None,
    )
    .await;
    assert!(resp.status().is_success(), "create_table: {}", resp.status());
    let body = body_text(resp).await;
    let r = json_payload(&body);
    assert!(
        r["result"]["isError"].as_bool() != Some(true),
        "会话内 DML（身份接线）: {body}"
    );

    let insert = serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "dsqp_execute", "arguments": {
            "operation": "insert", "table": "sess_t",
            "data": {"id": "s1", "v": "sesame"}, "mode": "create"
        }}
    })
    .to_string();
    let resp = serve_rmcp_request(
        mcp_post(&insert, Some(&session_id)),
        Arc::clone(&server),
        Arc::clone(&sessions),
        principal.clone(),
        None,
    )
    .await;
    assert!(resp.status().is_success(), "insert: {}", resp.status());
    let body = body_text(resp).await;
    let r = json_payload(&body);
    assert!(
        r["result"]["isError"].as_bool() != Some(true),
        "会话内 insert: {body}"
    );
}
