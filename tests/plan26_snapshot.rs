//! Plan 26 阶段 5：配置快照导出/导入 + 三层漂移对比集成测试。
//!
//! - GET /api/config/snapshot：快照含元数据（格式版本/落盘状态）+ 完整 config。
//! - POST /api/config/snapshot：apply=false 预览（diff 报告不动状态）；apply=true
//!   走 update_config（A 类热调字段生效、C 类字段明确拒绝且快照回退）。
//! - GET /api/config/drift：无 pks.toml 时 comparable=false；落盘后 env_overrides
//!   + runtime_drift 两张扁平 diff（热切换未落盘的字段在 runtime_drift 现形）。
//!
//! 独立测试目标（--test plan26_snapshot）：只编译本文件 + lib。
#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};

use pks_db::engine::PksDb;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;

fn build_test_request(method: Method, path: &str, body: Option<String>) -> Request<Full<Bytes>> {
    let mut b = Request::builder().method(method).uri(path);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Full::new(Bytes::from(body.unwrap_or_default()))).unwrap()
}

async fn dispatch(req: Request<Full<Bytes>>, server: &McpServer) -> hyper::Response<Full<Bytes>> {
    let sessions = SessionManager::new();
    let limiter = pks_db::protocol::RateLimiter::new(pks_db::protocol::RateLimitConfig::default());
    let auth_sessions = pks_db::auth::session::SessionStore::new(3600, 100);
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<std::sync::Arc<pks_db::auth::Sm9Authenticator>> = None;
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;

    handle_request(
        req,
        server,
        &sessions,
        &None,
        &limiter,
        "127.0.0.1:0",
        &auth_sessions,
        &sm9_auth,
    )
    .await
    .unwrap()
}

async fn body_json(resp: hyper::Response<Full<Bytes>>) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn make_server() -> (McpServer, tempfile::TempDir) {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    (McpServer::new(db), temp)
}

/// 快照导出 → 预览导入（apply=false）：diff 报告变化字段数，配置不动。
#[tokio::test]
async fn snapshot_export_then_preview_import() {
    let (server, _temp) = make_server();

    // 导出
    let resp = dispatch(
        build_test_request(Method::GET, "/api/config/snapshot", None),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    assert_eq!(body["data"]["snapshot_format_version"], serde_json::json!(1));
    assert!(body["data"]["config"].is_object());
    let snapshot = body["data"].clone();

    // 预览导入（改一个 A 类字段再比对）
    let mut modified = snapshot.clone();
    modified["config"]["bitcask"]["flush_interval_ms"] = serde_json::json!(999);
    let payload = serde_json::json!({ "snapshot": modified, "apply": false });
    let resp = dispatch(
        build_test_request(
            Method::POST,
            "/api/config/snapshot",
            Some(payload.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["data"]["applied"], serde_json::json!(false));
    assert_eq!(body["data"]["changed_fields"], serde_json::json!(1));

    // 未应用：GET /api/config 回读原值
    let resp = dispatch(build_test_request(Method::GET, "/api/config", None), &server).await;
    let body = body_json(resp).await;
    assert_ne!(
        body["data"]["config"]["bitcask"]["flush_interval_ms"],
        serde_json::json!(999)
    );
}

/// 应用导入（apply=true）：A 类字段经 update_config 生效；审计线记录 config_change。
#[tokio::test]
async fn snapshot_apply_hotswap_field() {
    let (server, _temp) = make_server();

    let snapshot = serde_json::json!({
        "snapshot_format_version": 1,
        "config": {
            "version": 1,
            "bitcask": { "flush_interval_ms": 777 },
        },
    });
    let payload = serde_json::json!({ "snapshot": snapshot, "apply": true });
    let resp = dispatch(
        build_test_request(
            Method::POST,
            "/api/config/snapshot",
            Some(payload.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["data"]["applied"], serde_json::json!(true));
    assert!(body["data"]["applied_fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f.as_str().unwrap().contains("flush_interval_ms")));

    // 回读 = 新值（A 类热调即时生效）
    let resp = dispatch(build_test_request(Method::GET, "/api/config", None), &server).await;
    let body = body_json(resp).await;
    assert_eq!(
        body["data"]["config"]["bitcask"]["flush_interval_ms"],
        serde_json::json!(777)
    );

    // 审计线：config_change 记录存在（agent = config-snapshot-import）。
    // GET /api/audit 已移出 datafusion-integration 门（handler 零 datafusion
    // 依赖），任何 feature 集下均可断言。
    //
    // 审计写入是 channel 异步攒批（AUDIT_FLUSH_TIMEOUT=500ms，audit_log.rs），
    // POST 返回 ≠ 已落表——先等 flush 窗口过去再查。
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    {
        let resp = dispatch(
            build_test_request(
                Method::GET,
                "/api/audit?table=pks_config&limit=10",
                None,
            ),
            &server,
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body = body_json(resp).await;
        let entries = body["data"]["entries"].as_array().unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e["agent_id"].as_str().unwrap_or("") == "config-snapshot-import"),
            "audit line must record snapshot import"
        );
    }
}

/// 非法快照（version 错/缺 config）：400 拒绝。
#[tokio::test]
async fn snapshot_invalid_rejected() {
    let (server, _temp) = make_server();

    // 裸输入缺 snapshot 字段
    let resp = dispatch(
        build_test_request(
            Method::POST,
            "/api/config/snapshot",
            Some("{}".to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);

    // version 不合法（validate 拒）
    let bad = serde_json::json!({
        "snapshot": { "config": { "version": 99, "bitcask": {} } },
        "apply": true,
    });
    let resp = dispatch(
        build_test_request(
            Method::POST,
            "/api/config/snapshot",
            Some(bad.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);

    // 更高格式版本拒绝
    let newer = serde_json::json!({
        "snapshot": { "snapshot_format_version": 999, "config": {} },
    });
    let resp = dispatch(
        build_test_request(
            Method::POST,
            "/api/config/snapshot",
            Some(newer.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);
}

/// drift：无 pks.toml → comparable=false；落盘 + 热切换未落盘 → runtime_drift 现形。
#[tokio::test]
async fn drift_layers_reported() {
    let (server, temp) = make_server();

    // 无 pks.toml（config_path 指向 cwd/pks.toml——测试进程 cwd 不含，诚实降级）
    let resp = dispatch(
        build_test_request(Method::GET, "/api/config/drift", None),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    // 两种合法结果：comparable=false（无 toml），或 comparable=true 且可对比。
    // 断言结构而非环境（CI 机器 cwd 可能有 pks.toml）。
    assert!(body["data"]["comparable"].is_boolean());
    if body["data"]["comparable"] == serde_json::json!(false) {
        assert!(body["data"]["message"].is_string());
    } else {
        assert!(body["data"]["env_overrides"].is_array());
        assert!(body["data"]["runtime_drift"].is_array());
    }

    // 确定性场景：PKS_CONFIG_PATH 指向 TempDir 的 pks.toml，落盘基线后
    // 热切换一个字段不落盘 → runtime_drift 里该字段现形。
    // 注意：PKS_CONFIG_PATH 是进程级 env（测试进程共享），串行化靠
    // std::env::set_var（edition 2024 unsafe）+ 结束即还原。
    let cfg_file = temp.path().join("pks.toml");
    let baseline = serde_json::from_value::<pks_db::config::PksConfig>(
        serde_json::json!({ "version": 1 }),
    )
    .unwrap();
    baseline.save(&cfg_file).unwrap();
    let saved = std::env::var("PKS_CONFIG_PATH").ok();
    unsafe { std::env::set_var("PKS_CONFIG_PATH", &cfg_file) };

    // 热切换（PUT /api/config 不 persist）——flush_interval_ms 改动即 drift
    let mut cfg = baseline.clone();
    cfg.bitcask.flush_interval_ms = 4321;
    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/config",
            Some(serde_json::json!({ "config": cfg, "persist": false }).to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);

    let resp = dispatch(
        build_test_request(Method::GET, "/api/config/drift", None),
        &server,
    )
    .await;
    // 还原 env（后续断言 panic 也不留脏——用 match 兜底）
    match saved {
        Some(v) => unsafe { std::env::set_var("PKS_CONFIG_PATH", v) },
        None => unsafe { std::env::remove_var("PKS_CONFIG_PATH") },
    }
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["data"]["comparable"], serde_json::json!(true));
    let drift = body["data"]["runtime_drift"].as_array().unwrap();
    assert!(
        drift.iter().any(|d| d["field"].as_str().unwrap_or("").contains("flush_interval_ms")),
        "hot-swapped-but-not-persisted field must appear in runtime_drift: {drift:?}"
    );
}
