//! SSRF 防护 — 出站 URL 安全校验
//!
//! 拦截对内网地址、云元数据服务（如 169.254.169.254）、本地回环的出站请求。
//! 在发起任何用户可控的 HTTP/TCP 请求前调用 [`validate_safe_url`]。
//!
//! 修复 A-72 / A-76 / A-84-1：3 处同源 SSRF 漏洞统一收敛至此。

use crate::error::{PksError, PksResult};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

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

    if let Some(ip) = parse_host_ip(&h) {
        return is_unsafe_ip(ip);
    }

    // B112: 内网域名后缀 — 扩展列表防止 SSRF 绕过
    // 原 .internal/.local/.localhost 遗漏 .corp/.lan/.intranet/.home/.arpa 等
    if h.ends_with(".internal")
        || h.ends_with(".local")
        || h.ends_with(".localhost")
        || h.ends_with(".corp")
        || h.ends_with(".lan")
        || h.ends_with(".intranet")
        || h.ends_with(".home")
        || h.ends_with(".home.arpa")
    {
        return true;
    }

    false
}

fn parse_host_ip(host: &str) -> Option<IpAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(normalize_ip(ip));
    }
    parse_ipv4_integer(host).map(|ip| IpAddr::V4(Ipv4Addr::from(ip)))
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        other => other,
    }
}

fn parse_ipv4_integer(host: &str) -> Option<u32> {
    let value = if let Some(hex) = host.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).ok()?
    } else if host.chars().all(|c| c.is_ascii_digit()) {
        host.parse::<u32>().ok()?
    } else {
        return None;
    };
    Some(value)
}

fn is_unsafe_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_unsafe_ipv4(ip),
        IpAddr::V6(ip) => is_unsafe_ipv6(ip),
    }
}

fn is_unsafe_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.octets()[0] == 0
}

fn is_unsafe_ipv6(ip: Ipv6Addr) -> bool {
    ip.is_loopback() || ip.is_unspecified() || ip.is_unique_local() || ip.is_unicast_link_local()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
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
        assert!(validate_safe_url("http://2130706433").is_err());
        assert!(validate_safe_url("http://0x7f000001").is_err());
        assert!(validate_safe_url("http://[::ffff:127.0.0.1]").is_err());
        assert!(validate_safe_url("http://[fc00::1]").is_err());
    }

    #[test]
    fn allows_safe_hosts() {
        assert!(validate_safe_url("https://api.openai.com/v1/embeddings").is_ok());
        assert!(validate_safe_url("http://example.com:8080/path").is_ok());
        assert!(validate_safe_url("http://8.8.8.8").is_ok());
        assert!(validate_safe_url("http://172.32.0.1").is_ok());
    }
}
