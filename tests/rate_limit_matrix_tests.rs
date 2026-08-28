//! 限流矩阵测试（spec §10.3.10 部署面）
//!
//! 两层：
//! 1. RateLimiter 单测——窗口/配额语义（热调缩窗，不跑满生产 60s 窗口）
//! 2. 真网络超限——http_network_smoke 同款 serve_http + reqwest，热调
//!    limiter 为极小配额后打爆，断言 429 + 结构化错误体

#![cfg(feature = "http-server")]

use pks_db::protocol::RateLimitConfig;
use pks_db::protocol::RateLimiter;
use serde_json::json;

// ── 第 1 层：限流器窗口语义 ────────────────────────────────────────

#[test]
fn rl_window_quota_enforced() {
    let limiter = RateLimiter::new(RateLimitConfig {
        window_secs: 60,
        max_requests: 1000,
        ..Default::default()
    });
    // 热调缩窗：2 秒窗口 / 3 次配额
    limiter.set_runtime_params(2, 3);
    let cfg = limiter.effective_config();
    assert_eq!((cfg.window_secs, cfg.max_requests), (2, 3), "热调生效");

    for i in 1..=3 {
        assert!(limiter.check("client-a"), "窗口内第 {i} 次应放行");
    }
    assert!(!limiter.check("client-a"), "第 4 次应限流");
    // 剩余额度归零
    assert_eq!(limiter.remaining_requests("client-a"), 0);

    // 客户端隔离：client-b 配额独立
    assert!(limiter.check("client-b"), "另一客户端不受牵连");

    // 窗口滑过（2s + 余量）→ 配额恢复
    std::thread::sleep(std::time::Duration::from_millis(2300));
    assert!(limiter.check("client-a"), "窗口滑过后配额恢复");
}

#[test]
fn rl_runtime_override_release() {
    let limiter = RateLimiter::with_defaults();
    limiter.set_runtime_params(1, 2);
    assert_eq!(limiter.effective_config().max_requests, 2);
    // 0 = 解除覆盖回落基线（plan26 3.4 语义）
    limiter.set_runtime_params(0, 0);
    let base = limiter.effective_config();
    assert_eq!(base.max_requests, 1000, "回落基线配额");
    assert_eq!(base.window_secs, 60, "回落基线窗口");
}

// ── 第 2 层：真网络 429 ────────────────────────────────────────────

fn free_port() -> std::io::Result<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").map(|l| l.local_addr().unwrap().port())
}

#[tokio::test]
async fn rl_http_real_network_429_when_exceeded() {
    unsafe {
        std::env::set_var("PKS_SERVER_API_KEY", "smoke-test-key");
    }
    // 全局限流器热调极小配额（serve_http 构建后经 GLOBAL_LIMITER 生效）
    let port = free_port().expect("空闲端口");
    let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = tokio::spawn(async move {
        pks_db::mcp::http::serve_http(db, addr).await
    });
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

    // 基线：限流前可通
    let ok = client
        .post(format!("{base}/dsqp"))
        .json(&json!({"operation":"query","table":"t"}))
        .send()
        .await
        .expect("基线请求");
    assert!(ok.status().as_u16() != 429, "基线不应 429: {}", ok.status());

    // 热调全局 limiter 为 2 次配额（PUT /api/limits——顺带覆盖 admin 热调 API）
    let put = client
        .put(format!("{base}/api/limits"))
        .json(&json!({"window_secs": 60, "max_requests": 2}))
        .send()
        .await
        .expect("热调 limits");
    assert!(put.status().is_success(), "PUT /api/limits: {}", put.status());
    let mut saw_429 = false;
    for _ in 0..6 {
        let r = client
            .post(format!("{base}/dsqp"))
            .json(&json!({"operation":"query","table":"t"}))
            .send()
            .await
            .expect("压测请求");
        if r.status().as_u16() == 429 {
            saw_429 = true;
            let body: serde_json::Value = r.json().await.unwrap_or(json!({}));
            assert!(
                body.get("error").is_some() || body.get("status").is_some(),
                "429 应结构化错误体: {body}"
            );
            break;
        }
    }
    assert!(saw_429, "打爆配额后应收到 429");
    // 恢复默认（防污染同进程其他套件）
    let _ = client
        .put(format!("{base}/api/limits"))
        .json(&json!({"window_secs": 0, "max_requests": 0}))
        .send()
        .await;
    server.abort();
}
