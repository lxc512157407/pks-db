//! Dashboard 静态资源服务（plan26 0.1）
//!
//! 嵌入清单由 build.rs 生成（dashboard/dist 存在时递归枚举 include_bytes!，
//! 缺失时为空清单——fresh clone 不破编译）。路由入口在 http.rs 主 match 尾部：
//! - 精确资源（/assets/*、/favicon.svg、/icons.svg、/index.html）→ 嵌入字节
//! - `/` 与非 API/协议前缀的 GET 路径 → index.html（SPA 深链刷新 fallback）
//!
//! 静态资源不设认证（登录页本身必须可达；数据面 API 各自保持 API Key/SM9 门）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};

use super::http_helpers::json_response;

include!(concat!(env!("OUT_DIR"), "/dashboard_manifest.rs"));

/// 按扩展名推 Content-Type（Vite 产物只出现这几种；未知扩展走下载语义）
fn mime_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "map" => "application/json",
        _ => "application/octet-stream",
    }
}

fn asset_response(path: &str, body: &'static [u8]) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", mime_type(path))
        // hash 文件名内容不可变，可长缓存；index.html 不缓存（SPA 入口要拿新 hash）
        .header(
            "Cache-Control",
            if path == "/index.html" {
                "no-cache"
            } else {
                "public, max-age=31536000, immutable"
            },
        )
        .body(Full::new(Bytes::from_static(body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

/// 精确资源匹配（静态资产请求；未嵌入时返回 404 JSON 引导构建）
pub fn serve_asset(path: &str) -> Response<Full<Bytes>> {
    if let Some((_, body)) = DASHBOARD_FILES.iter().find(|(p, _)| *p == path) {
        return asset_response(path, body);
    }
    json_response(
        StatusCode::NOT_FOUND,
        &serde_json::json!({
            "error": "static asset not found",
            "hint": "dashboard/dist 未嵌入或资源已更新；在 dashboard/ 下 npm run build 后重新 cargo build"
        }),
    )
}

/// SPA 入口：嵌入存在 → index.html；空清单（dist 未构建）→ 引导 JSON
pub fn serve_index() -> Response<Full<Bytes>> {
    if let Some((_, body)) = DASHBOARD_FILES
        .iter()
        .find(|(p, _)| *p == "/index.html")
    {
        return asset_response("/index.html", body);
    }
    json_response(
        StatusCode::NOT_FOUND,
        &serde_json::json!({
            "error": "dashboard not embedded",
            "hint": "构建前端后重新编译：cd dashboard && npm install && npm run build && cargo build"
        }),
    )
}
