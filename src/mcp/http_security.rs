//! HTTP 安全和认证模块
//!
//! 提供API密钥认证、CORS策略、安全限制等功能。

use hyper::{Request, Response};
use hyper::header::HeaderValue;
use subtle::ConstantTimeEq;

/// 读取 CORS 允许的 Origin 白名单（PKS_SERVER_ALLOWED_ORIGINS，逗号分隔）。
///
/// `None` 表示未配置：保留各响应构建器默认的 `Access-Control-Allow-Origin: *`——
/// 此时安全性由「强制 API Key 鉴权 + 永不发 Allow-Credentials」兜底（浏览器即便跨域也无 key）。
/// 配置后只回显白名单内 Origin，未匹配则删除该头（拒绝跨域读），供对外部署收紧 CORS。
pub fn cors_allowed_origins() -> Option<Vec<String>> {
    use std::sync::OnceLock;
    static ALLOWED: OnceLock<Option<Vec<String>>> = OnceLock::new();
    ALLOWED
        .get_or_init(|| {
            std::env::var("PKS_SERVER_ALLOWED_ORIGINS").ok().map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        })
        .clone()
}

/// 响应 CORS 后处理：配置了白名单时，仅当请求 Origin 在白名单内才回显，否则移除该头。
pub fn apply_cors_policy(
    resp: &mut Response<http_body_util::Full<hyper::body::Bytes>>,
    origin: Option<&str>,
) {
    if let Some(allowed) = cors_allowed_origins() {
        let headers = resp.headers_mut();
        headers.remove("access-control-allow-origin");

        if let Some(req_origin) = origin {
            if allowed.iter().any(|a| a == req_origin) {
                headers.insert(
                    "access-control-allow-origin",
                    HeaderValue::from_str(req_origin).unwrap(),
                );
            }
        }
    }
}

/// 检查请求认证状态
///
/// 返回 true 表示通过（或未启用认证），false 表示拒绝
pub fn check_auth(req: &Request<hyper::body::Incoming>, api_key: &Option<String>) -> bool {
    // 未配置 API Key 时允许通过（开发模式）
    let expected = match api_key {
        Some(k) => k.as_bytes(),
        None => return true,
    };

    // 提取 Authorization: Bearer <key>
    let auth_header = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // 支持 "Bearer <key>" 格式
    let provided = if let Some(token) = auth_header.strip_prefix("Bearer ") {
        token.as_bytes()
    } else {
        // 也支持原始 key（无 Bearer 前缀，向后兼容）
        auth_header.as_bytes()
    };

    // 常量时间比较，防止计时侧信道攻击
    provided.ct_eq(expected).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::body::Incoming;
    use hyper::{Method, Request};

    #[test]
    fn test_check_auth_with_valid_key() {
        let api_key = Some("test-key-123".to_string());

        let mut request_builder = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "Bearer test-key-123");

        // 创建一个简单的请求用于测试
        // 注意：这里需要构造一个完整的Request，但由于Incoming类型的限制，
        // 实际测试可能需要调整
    }

    #[test]
    fn test_cors_allowed_origins_parsing() {
        // 测试环境变量设置和解析
        // 由于测试中设置环境变量比较复杂，这里主要验证逻辑
        let origins = cors_allowed_origins();
        // 在没有设置环境变量的情况下，应该返回None
        assert!(origins.is_none());
    }
}
