#![cfg(feature = "http-server")]
//! Plan 26 0.1：Dashboard 静态资源嵌入服务集成测试。
//!
//! 铁律 17：AAA + 精确断言。独立小测试目标（--test plan26_dashboard_static）。
//!
//! 嵌入内容依赖 dashboard/dist 是否已构建：存在时测资源行为，
//! 空清单（fresh clone / CI 未构建前端）时测降级 JSON。两路径闭环。

use pks_db::mcp::http_static::{serve_asset, serve_index};

/// index 入口：dist 已嵌入 → 200 + text/html + no-cache；
/// 空清单 → 404 + application/json 引导（两种环境各自必须成立）
#[test]
fn index_served_as_html_or_guided_json() {
    let resp = serve_index();
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    if resp.status() == hyper::StatusCode::OK {
        assert!(ct.starts_with("text/html"), "index must be html, got {ct}");
        assert_eq!(
            resp.headers().get("cache-control").unwrap(),
            "no-cache",
            "SPA 入口不可长缓存（要拿新 hash 文件名）"
        );
    } else {
        assert_eq!(resp.status(), hyper::StatusCode::NOT_FOUND);
        assert!(
            ct.starts_with("application/json"),
            "empty-manifest fallback must be JSON, got {ct}"
        );
    }
}

/// 未命中资源：404 + JSON（不给空 200，也不给 HTML——静态资源请求不走 SPA fallback）
#[test]
fn asset_miss_returns_404_json() {
    let resp = serve_asset("/assets/__no_such_file__.js");
    assert_eq!(resp.status(), hyper::StatusCode::NOT_FOUND);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.starts_with("application/json"), "miss must be JSON, got {ct}");
}

/// 嵌入资源命中路径：MIME + immutable 缓存（dist 存在时生效，空清单环境跳过）
#[test]
fn embedded_asset_has_mime_and_immutable_cache() {
    let index = serve_index();
    if index.status() != hyper::StatusCode::OK {
        return; // 空清单环境（CI fresh clone）：降级路径已由前两测覆盖
    }
    // 从嵌入清单反查一个真实 assets 条目——serve_asset 是清单闭包，
    // 唯一稳定的探测途径：favicon.svg（Vite public 目录固定产物）
    let resp = serve_asset("/favicon.svg");
    assert_eq!(resp.status(), hyper::StatusCode::OK, "favicon.svg 应已嵌入");
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "image/svg+xml"
    );
    assert_eq!(
        resp.headers().get("cache-control").unwrap(),
        "public, max-age=31536000, immutable"
    );
}
