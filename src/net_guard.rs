//! SSRF 防护 — 出站 URL 安全校验
//!
//! 拦截对内网地址、云元数据服务（如 169.254.169.254）、本地回环的出站请求。
//! 在发起任何用户可控的 HTTP/TCP 请求前调用 [`validate_safe_url`]。
//!
//! 修复 A-72 / A-76 / A-84-1：3 处同源 SSRF 漏洞统一收敛至此。

use crate::error::{PksError, PksResult};

/// 校验用户提供的 URL 是否指向安全（非内网）目标。
///
/// 规则：
/// - 必须是 `http://` 或 `https://`
/// - host 不能是回环（`localhost` / `127.0.0.1` / `::1` / `0.0.0.0`）
/// - host 不能是私有段（`10.x` / `172.16-31.x` / `192.168.x`）
/// - host 不能是 link-local（`169.254.x`，含云元数据 `169.254.169.254`）
/// - host 不能以 `.internal` / `.local` / `.localhost` 结尾
pub(crate) fn validate_safe_url(url: &str) -> PksResult<()> {
    // 1. scheme 校验
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://") {
        r
    } else {
        return Err(PksError::ValidationError(format!(
            "URL 必须以 http:// 或 https:// 开头: {}",
            url
        )));
    };

    // 2. 提取 host（authority 段，去掉 userinfo@ 与 :port）
    let host = extract_host(rest);
    if host.is_empty() {
        return Err(PksError::ValidationError(format!("URL host 为空: {}", url)));
    }

    // 3. 去掉 IPv6 方括号
    let host = host.trim_start_matches('[').trim_end_matches(']');

    if is_unsafe_host(host) {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网/回环地址: {}",
            url
        )));
    }
    Ok(())
}

/// 从 scheme 之后的字符串提取 host。
/// 处理 `userinfo@host:port` / `host:port` / `[ipv6]:port` 等形式。
fn extract_host(after_scheme: &str) -> &str {
    // 截到第一个 / ? # 之前（path / query / fragment 边界）
    let authority = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => &after_scheme[..idx],
        None => after_scheme,
    };
    // 去掉 userinfo@
    let host_port = match authority.rfind('@') {
        Some(idx) => &authority[idx + 1..],
        None => authority,
    };
    // 去掉端口（注意 IPv6 [::1]:port）
    if host_port.starts_with('[') {
        match host_port.find("]:") {
            Some(idx) => &host_port[..idx + 1], // 含 ]
            None => host_port,
        }
    } else {
        match host_port.rfind(':') {
            Some(idx) => &host_port[..idx],
            None => host_port,
        }
    }
}

/// 判断 host 是否为受限目标（回环 / 私有段 / link-local / 内网域名后缀）。
fn is_unsafe_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();

    // 回环 / 未指定
    if matches!(h.as_str(), "localhost" | "127.0.0.1" | "::1" | "0.0.0.0") {
        return true;
    }

    // 点分十进制 IPv4 私有/保留段
    if let Some(true) = check_ipv4(&h) {
        return true;
    }

    // 内网域名后缀
    if h.ends_with(".internal") || h.ends_with(".local") || h.ends_with(".localhost") {
        return true;
    }

    false
}

/// 若 host 是点分十进制 IPv4，返回 `Some(是否受限)`；否则返回 `None`。
fn check_ipv4(host: &str) -> Option<bool> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let octets: Vec<u8> = parts.iter().filter_map(|p| p.parse::<u8>().ok()).collect();
    if octets.len() != 4 {
        return None;
    }
    let [a, b] = [octets[0], octets[1]];
    Some(match a {
        // 0.0.0.0/8 — 本网络
        0 => true,
        // 10.0.0.0/8 — 私有
        10 => true,
        // 127.0.0.0/8 — 回环（兜底整个段）
        127 => true,
        // 169.254.0.0/16 — link-local（含云元数据 169.254.169.254）
        169 if b == 254 => true,
        // 172.16.0.0/12 — 私有（172.16 - 172.31）
        172 if (16..=31).contains(&b) => true,
        // 192.168.0.0/16 — 私有
        192 if b == 168 => true,
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::cognitive_complexity)]
    fn rejects_unsafe_schemes_and_hosts() {
        assert!(validate_safe_url("ftp://example.com").is_err());
        assert!(validate_safe_url("http://127.0.0.1").is_err());
        assert!(validate_safe_url("http://localhost").is_err());
        assert!(validate_safe_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_safe_url("http://10.0.0.1").is_err());
        assert!(validate_safe_url("http://192.168.1.1").is_err());
        assert!(validate_safe_url("http://172.16.0.1").is_err());
        assert!(validate_safe_url("http://172.31.255.255").is_err());
        assert!(validate_safe_url("http://host.internal").is_err());
        assert!(validate_safe_url("http://host.local").is_err());
    }

    #[test]
    fn allows_safe_hosts() {
        assert!(validate_safe_url("https://api.openai.com/v1/embeddings").is_ok());
        assert!(validate_safe_url("http://example.com:8080/path").is_ok());
        assert!(validate_safe_url("http://8.8.8.8").is_ok());
        assert!(validate_safe_url("http://172.32.0.1").is_ok());
    }

    // SSRF 边界分支补充（铁律 16 例外：私有函数单元测试内嵌，安全关键代码）
    #[test]
    fn rejects_unsafe_edge_hosts() {
        // IPv6 回环（去方括号后命中 ::1）
        assert!(validate_safe_url("http://[::1]/").is_err());
        // IPv6 带端口
        assert!(validate_safe_url("http://[::1]:8080/").is_err());
        // 0.0.0.0 未指定地址（回环兜底 + 0.0.0.0/8 段）
        assert!(validate_safe_url("http://0.0.0.0").is_err());
        // .localhost 后缀
        assert!(validate_safe_url("http://svc.localhost").is_err());
        // 空 host（scheme 后直接是路径）
        assert!(validate_safe_url("http:///path").is_err());
        // 非 IPv4 四段非法 host 不应 panic（check_ipv4 返回 None，走域名后缀分支）
        assert!(validate_safe_url("http://999.999.999.999").is_ok());
    }

    #[test]
    fn allows_safe_userinfo_and_ipv6() {
        // userinfo@ 安全域名：extract_host 去掉 userinfo 段
        assert!(validate_safe_url("http://user@api.example.com/").is_ok());
        // 安全 IPv6
        assert!(validate_safe_url("http://[2001:4860:4860::8888]/").is_ok());
    }
}
