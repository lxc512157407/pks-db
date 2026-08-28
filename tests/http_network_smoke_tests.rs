//! 部署面真实网络 HTTP 冒烟（验证报告 §七 划界项的补验）
//!
//! 与 mcp_http_core_tests（in-process handle_request）不同：本套件起
//! `serve_http` **真实 TCP 监听**，用 reqwest 真客户端走网络栈打端点——
//! 覆盖"socket 绑定/HTTP 解析/连接管理"这一层 in-process 测试不可见的面。
//! 门控 http-server；reqwest 经 distributed（默认开）可用。

#![cfg(feature = "http-server")]

use pks_db::engine::PksDbBuilder;
use serde_json::json;

/// 找一个空闲端口（监听后立释，有小概率竞态——失败重跑即可）
fn free_port() -> std::io::Result<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").map(|l| l.local_addr().unwrap().port())
}

#[tokio::test]
async fn http_real_network_health_and_dsqp_roundtrip() {
    // EPMC-001：loopback 也强制 API Key（serve_http 无 key 即拒启）——
    // 冒烟按生产语义带 key 走真实认证路径
    unsafe {
        std::env::set_var("PKS_SERVER_API_KEY", "smoke-test-key");
    }
    let port = free_port().expect("空闲端口");
    let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();

    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = tokio::spawn(async move {
        pks_db::mcp::http::serve_http(db, addr).await
    });
    // 监听就绪窗口（serve_http bind → accept 就绪）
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

    let client = reqwest::Client::builder()
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert("Authorization", "Bearer smoke-test-key".parse().unwrap());
            h
        })
        .build()
        .expect("client");
    let base = format!("http://127.0.0.1:{port}");

    // 1. /health：真实网络 GET
    let resp = client
        .get(format!("{base}/health"))
        .send()
        .await
        .expect("真网络 /health");
    assert!(resp.status().is_success(), "health 状态: {}", resp.status());
    let body: serde_json::Value = resp.json().await.expect("health JSON");
    assert_eq!(body["status"], "ok", "{body}");

    // 2. POST /dsqp：建表→插入→查询全链路（真网络 DSQP 往返）
    let ins = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"admin","action":"create_table",
            "table_name":"net_t",
            "fields":[
                {"name":"id","field_type":"i64","primary_key":true},
                {"name":"v","field_type":"string"}]}))
        .send()
        .await
        .expect("真网络建表");
    assert!(ins.status().is_success(), "建表状态: {}", ins.status());

    let ins = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"insert","table":"net_t",
            "data":{"id":1,"v":"真实网络"}}))
        .send()
        .await
        .expect("真网络插入");
    assert!(ins.status().is_success(), "插入状态: {}", ins.status());

    let q = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"query","table":"net_t","filters":{"id":1}}))
        .send()
        .await
        .expect("真网络查询");
    assert!(q.status().is_success(), "查询状态: {}", q.status());
    let body: serde_json::Value = q.json().await.expect("查询 JSON");
    assert_eq!(body["total"], json!(1), "真网络往返: {body}");
    assert!(body["trace_id"].as_str().is_some_and(|t| !t.is_empty()),
        "trace_id 应存在: {body}");

    // 3. SSE 端点真网络访问（D9 验收的网络面：Content-Type 协商）
    let sse = client
        .get(format!("{base}/dsqp/events/999"))
        .send()
        .await
        .expect("真网络 SSE");
    assert!(sse.status().is_success(), "SSE 状态: {}", sse.status());
    let ct = sse
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(ct.starts_with("text/event-stream"), "SSE CT: {ct}");

    server.abort();
}
