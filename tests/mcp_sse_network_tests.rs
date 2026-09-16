//! SSE 旁路与真实服务器层 E2E（plan41 §11.49）
//!
//! 覆盖 in-process handle_request 打不到的两层：
//! 1. **SSE 旁路**（`/api/migration/tasks/progress`）：在 serve_http 连接循环内
//!    分流（http.rs SSE 分流位于 handle_request 之前——BoxBody 装不进 Full<Bytes>），
//!    只能经真实 TCP 层到达。
//! 2. **真网络栈**：socket 绑定/HTTP 解析/连接管理（复用 http_network_smoke_tests
//!    模式：free_port + tokio::spawn(serve_http) + reqwest 客户端）。
//!
//! 运行：cargo test --test mcp_sse_network_tests -- --test-threads=1

#![cfg(feature = "http-server")]

use pks_db::engine::PksDbBuilder;
use serde_json::json;

fn free_port() -> std::io::Result<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").map(|l| l.local_addr().unwrap().port())
}

/// 起真服务器并等监听就绪，返回 (base_url, api_key)
async fn spawn_server() -> (String, &'static str) {
    const KEY: &str = "sse-net-test-key";
    unsafe {
        std::env::set_var("PKS_SERVER_API_KEY", KEY);
    }
    let port = free_port().expect("空闲端口");
    let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();

    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    tokio::spawn(async move {
        let _ = pks_db::mcp::http::serve_http(db, addr).await;
    });
    // 监听就绪窗口
    for _ in 0..50 {
        if std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_millis(100),
        )
        .is_ok()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    (format!("http://127.0.0.1:{port}"), KEY)
}

fn client_with_key(key: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert("Authorization", format!("Bearer {key}").parse().unwrap());
            h
        })
        .build()
        .expect("client")
}

/// SSE progress 缺 task_id：经真实网络层到达 SSE 旁路 → 400 纯文本
/// （handler 语义：非 EventSource 兼容的 400 错误 body，task.rs:196-205）
#[tokio::test]
async fn sse_progress_missing_task_id_via_real_network() {
    let (base, key) = spawn_server().await;
    let client = client_with_key(key);

    let resp = client
        .get(format!("{base}/api/migration/tasks/progress"))
        .send()
        .await
        .expect("真网络 SSE progress");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "缺 task_id 应 400（SSE 旁路到达 handler 校验层）"
    );
    let text = resp.text().await.expect("错误 body 文本");
    assert!(
        text.contains("task_id"),
        "错误 body 应含 task_id 提示，got: {text}"
    );
}

/// SSE progress 幽灵任务：200 SSE 流 + 终态事件后自然关闭
/// （handler 对不存在任务推 task_not_found 帧后 stop——task.rs 轮询循环）
#[tokio::test]
async fn sse_progress_ghost_task_streams_not_found_then_closes() {
    let (base, key) = spawn_server().await;
    let client = client_with_key(key);

    let resp = client
        .get(format!("{base}/api/migration/tasks/progress?task_id=ghost_sse_404"))
        .send()
        .await
        .expect("真网络 SSE progress 幽灵任务");
    assert_eq!(resp.status(), reqwest::StatusCode::OK, "SSE 流式端点恒 200");
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        ct.contains("text/event-stream"),
        "SSE 响应应带 text/event-stream，got: {ct}"
    );
    // 幽灵任务：500ms 轮询一帧，终态帧后流关闭（3s 上限防挂死）
    let body = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        resp.text(),
    )
    .await
    .expect("SSE 流应在终态帧后关闭（3s 内）")
    .expect("SSE body");
    assert!(
        body.contains("ghost_sse_404") || body.contains("not_found") || body.contains("error"),
        "幽灵任务应推 not_found/error 帧，got: {body}"
    );
}

/// SSE progress 认证门：无 key 经真网络访问 → 401（SSE 旁路同样过认证）
#[tokio::test]
async fn sse_progress_unauthorized_via_real_network() {
    let (base, _key) = spawn_server().await;
    let anon = reqwest::Client::new();

    let resp = anon
        .get(format!("{base}/api/migration/tasks/progress?task_id=any"))
        .send()
        .await
        .expect("匿名 SSE progress");
    assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED, "SSE 旁路必须过认证门");
}

/// 对照面：普通 /api/info 经真网络层可达（验证 spawn_server 基础设施本身）
#[tokio::test]
async fn api_info_via_real_network() {
    let (base, key) = spawn_server().await;
    let client = client_with_key(key);

    let resp = client
        .get(format!("{base}/api/info"))
        .send()
        .await
        .expect("真网络 /api/info");
    assert!(resp.status().is_success(), "api/info 状态: {}", resp.status());
    let body: serde_json::Value = resp.json().await.expect("info JSON");
    assert!(body.get("success").is_some() || body.get("data").is_some(), "info 信封: {body}");
}
