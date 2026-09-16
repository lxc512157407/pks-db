//! Actuate 辅助模块 - Webhook 执行相关函数

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 当前 Unix 时间戳（秒）
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 解析 HTTP URL 为 (host, port, path)，仅处理 http://
fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rfind(':') {
        Some(idx) => {
            let p = host_port[idx + 1..].parse::<u16>().ok()?;
            (host_port[..idx].to_string(), p)
        }
        None => (host_port.to_string(), 80),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port, path.to_string()))
}

impl DsqpExecutor {
    /// 执行 Webhook 调用 — 发送真实 HTTP POST 请求
    ///
    /// HTTP URL：用 std::net::TcpStream 发送原始 HTTP 请求（零额外依赖）
    /// HTTPS URL：当启用 `remote-embed` feature 时用 reqwest，否则返回明确错误
    pub(crate) fn execute_webhook(&self, url: &str, payload: &Value) -> PksResult<Value> {
        // A-72 + A4：SSRF 防护——文本校验 + DNS 解析复检（堵 DNS rebinding）
        // 🟠-1 修复：resolve_and_validate 返回解析到的合法 SocketAddr，
        // 用 IP 直接连接（IP pinning），避免二次 DNS 解析导致 rebinding。
        let safe_addrs = crate::net_guard::resolve_and_validate(url)?;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(PksError::ValidationError("invalid Webhook URL".into()));
        }

        let body = serde_json::to_string(payload)
            .map_err(|e| PksError::JsonError(format!("payload serialization failed: {}", e)))?;

        // HTTPS 分支
        #[cfg(feature = "remote-embed")]
        if url.starts_with("https://") {
            return self.webhook_https_via_reqwest(url, &body);
        }

        #[cfg(not(feature = "remote-embed"))]
        if url.starts_with("https://") {
            return Err(PksError::Internal(format!(
                "HTTPS webhook requires TLS support which is not enabled; enable the remote-embed feature (reqwest). URL: {}",
                url
            )));
        }

        // HTTP 分支：用 std::net::TcpStream 发送原始 HTTP POST
        let (host, port, path) = parse_http_url(url)
            .ok_or_else(|| PksError::ValidationError(format!("failed to parse HTTP URL: {}", url)))?;

        let req_str = format!(
            "POST {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: pks-db/actuate\r\n\r\n{}",
            path,
            host,
            port,
            body.len(),
            body
        );

        // 🟠-1 修复：优先用 resolve_and_validate 返回的安全地址连接（IP pinning），
        // 避免 TcpStream::connect((host, port)) 二次 DNS 解析导致 rebinding。
        let connect_target: std::net::SocketAddr = if let Some(first) = safe_addrs.first() {
            // 用解析到的安全 IP + 原始端口重建 SocketAddr
            std::net::SocketAddr::new(first.ip(), port)
        } else {
            // host 本身是 IP（已通过校验），或解析结果为空（IP 直连场景）
            std::net::SocketAddr::new(
                host.parse()
                    .map_err(|_| PksError::Internal(format!("failed to resolve host to IP: {}", host)))?,
                port,
            )
        };
        let mut stream = TcpStream::connect(connect_target).map_err(|e| {
            PksError::Internal(format!("webhook: TCP connect failed ({}): {}", connect_target, e))
        })?;
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .map_err(|e| PksError::Internal(format!("failed to set read timeout: {}", e)))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(15)))
            .map_err(|e| PksError::Internal(format!("failed to set write timeout: {}", e)))?;

        stream
            .write_all(req_str.as_bytes())
            .map_err(|e| PksError::Internal(format!("webhook: write failed: {}", e)))?;

        let mut resp_raw = String::new();
        // H9 修复：限制响应大小为 1MB，防止内存耗尽
        let mut buf = [0u8; 8192];
        let mut total_read = 0;
        const MAX_RESPONSE_SIZE: usize = 1024 * 1024; // 1MB
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total_read += n;
                    if total_read > MAX_RESPONSE_SIZE {
                        return Err(PksError::Internal("webhook response exceeds the 1MB limit".into()));
                    }
                    // read 返回 n ≤ buf.len()，get 切片防越界（失败时退化为空串）
                    resp_raw.push_str(&String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])));
                }
                Err(e) => {
                    return Err(PksError::Internal(format!("webhook: failed to read response: {}", e)));
                }
            }
        }

        let status_line = resp_raw.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("0")
            .to_string();

        tracing::info!(
            url = %url,
            http_status = %status_code,
            payload_size = body.len(),
            "webhook HTTP POST request sent"
        );

        Ok(json!({
            "status": "sent",
            "url": url,
            "http_status": status_code,
            "payload_size": body.len(),
        }))
    }

    /// HTTPS Webhook 通过 reqwest（仅 remote-embed feature 启用时编译）
    #[cfg(feature = "remote-embed")]
    fn webhook_https_via_reqwest(&self, url: &str, body: &str) -> PksResult<Value> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none()) // A4：禁跟随重定向，堵 redirect SSRF
            .build()
            .map_err(|e| PksError::Internal(format!("failed to build HTTP client: {}", e)))?;

        let resp = client
            .post(url)
            .header("Content-Type", "application/json")
            .header("User-Agent", "pks-db/actuate")
            .body(body.to_string())
            .send()
            .map_err(|e| PksError::Internal(format!("webhook: HTTPS request failed: {}", e)))?;

        let status = resp.status().as_u16();
        tracing::info!(
            url = %url,
            http_status = status,
            payload_size = body.len(),
            "webhook HTTPS POST request sent"
        );

        Ok(json!({
            "status": "sent",
            "url": url,
            "http_status": status,
            "payload_size": body.len(),
        }))
    }
}

#[cfg(test)]
mod actuate_helpers_unit_tests {
    use super::*;

    #[test]
    fn now_secs_monotonic_nonzero() {
        let t1 = now_secs();
        assert!(t1 > 1_700_000_000, "Unix 秒量级: {t1}");
        std::thread::sleep(std::time::Duration::from_millis(1050));
        let t2 = now_secs();
        assert!(t2 >= t1, "单调不减");
    }

    #[test]
    fn parse_http_url_variants() {
        // host:port/path 全形态
        assert_eq!(
            parse_http_url("http://api.example.com:8080/hooks/x"),
            Some(("api.example.com".into(), 8080, "/hooks/x".into()))
        );
        // 无端口默认 80
        assert_eq!(
            parse_http_url("http://api.example.com/hook"),
            Some(("api.example.com".into(), 80, "/hook".into()))
        );
        // 无路径默认 /
        assert_eq!(
            parse_http_url("http://api.example.com:9000"),
            Some(("api.example.com".into(), 9000, "/".into()))
        );
        // 非 http 前缀 → None
        assert_eq!(parse_http_url("https://x.com/"), None);
        assert_eq!(parse_http_url("ftp://x.com/"), None);
        // 空 host → None
        assert_eq!(parse_http_url("http://:8080/x"), None);
        // 非数字端口 → None
        assert_eq!(parse_http_url("http://h.com:abc/x"), None);
    }
}
