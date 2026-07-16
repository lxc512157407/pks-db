//! SSRF 防护 — 出站 URL 安全校验
//!
//! 拦截对内网地址、云元数据服务（如 169.254.169.254）、本地回环的出站请求。
//! 在发起任何用户可控的 HTTP/TCP 请求前调用 [`validate_safe_url`]。
//!
//! 修复 A-72 / A-76 / A-84-1：3 处同源 SSRF 漏洞统一收敛至此。

use crate::error::{PksError, PksResult};
use crate::net_guard_core::{
    check_ipv4, extract_host, ipv6_embedded_ipv4, is_ip_unsafe, is_ipv4_mapped_unsafe,
    is_unsafe_host, is_unsafe_ipv6, normalize_ipv6,
};
use std::net::{IpAddr, ToSocketAddrs};

/// 校验用户提供的 URL 是否指向安全（非内网）目标。
///
/// 规则：
/// - 必须是 `http://` 或 `https://`
/// - host 不能是回环（`localhost` / `127.0.0.1` / `::1` / `0.0.0.0`）
/// - host 不能是私有段（`10.x` / `172.16-31.x` / `192.168.x`）
/// - host 不能是 link-local（`169.254.x`，含云元数据 `169.254.169.254`）
/// - host 不能以 `.internal` / `.local` / `.localhost` 结尾
pub fn validate_safe_url(url: &str) -> PksResult<()> {
    // 0. 基础验证：拒绝空 URL 和纯空白
    let trimmed_url = url.trim();
    if trimmed_url.is_empty() {
        return Err(PksError::ValidationError("URL 为空".into()));
    }

    // 0.5. 检查原始URL是否有前导或尾部空白（防止 trim 后绕过）
    if url != trimmed_url {
        return Err(PksError::ValidationError(
            "URL 包含前导或尾部空白字符".into(),
        ));
    }

    // 1. 协议检查：仅允许 http:// 和 https://
    let url_lower = trimmed_url.to_lowercase();
    if !url_lower.starts_with("http://") && !url_lower.starts_with("https://") {
        return Err(PksError::ValidationError(
            "仅支持 http:// 和 https:// 协议".into(),
        ));
    }

    // 1.5 防止协议大小写绕过（如 HttP://example.com）
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(PksError::ValidationError(
            "协议大小写异常：必须全小写 http 或 https".into(),
        ));
    }

    // 2. 提取 host 部分（去除 scheme 和路径）
    let after_scheme = if url_lower.starts_with("http://") {
        &trimmed_url[7..]
    } else {
        &trimmed_url[8..]
    };

    // 空协议后直接拒绝
    if after_scheme.is_empty() || after_scheme == "/" {
        return Err(PksError::ValidationError("协议后缺少 host".into()));
    }

    let host = extract_host(after_scheme);

    // 2.5. 去除尾部点号（防止 127.0.0.1. 绕过）
    let host = host.trim_end_matches('.');

    // 3. host 层检查：拦截内网域名、私有段 IP、云元数据服务
    if is_unsafe_host(host) {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网地址: {}",
            host
        )));
    }

    // 4. IPv6 特殊处理：规范化并检查映射的私有地址
    if host.contains(':') {
        let normalized_host = normalize_ipv6(host);

        // 4.1. 检查 IPv6 localhost 形式（::1, [::], 0::1 等）
        if is_unsafe_ipv6(&normalized_host) {
            return Err(PksError::ValidationError(format!(
                "IPv6 地址指向受限内网: {}",
                host
            )));
        }

        // 4.2. 检查 IPv4 映射的 IPv6 地址（::127.0.0.1, ::ffff:192.168.1.1 等）
        if is_ipv4_mapped_unsafe(host) {
            return Err(PksError::ValidationError(format!(
                "IPv6 映射的 IPv4 地址指向受限内网: {}",
                host
            )));
        }

        // 4.3. 检查十六进制冒号形式嵌入的 IPv4（6to4, ISATAP 等）
        if let Some(embedded) = ipv6_embedded_ipv4(&normalized_host) {
            if check_ipv4(&embedded) == Some(true) {
                return Err(PksError::ValidationError(format!(
                    "IPv6 地址嵌入的 IPv4 地址指向受限内网: {} (嵌入: {})",
                    host, embedded
                )));
            }
        }
    }

    Ok(())
}

/// 校验 host（域名或 IP）通过 DNS 解析后的所有 IP 地址是否均为安全（非内网）。
///
/// 流程：先 `validate_safe_url`（拦文本层绕过——进制 IP、IPv4 映射 IPv6、`.local` 后缀等），
/// 再把 host 解析为 IP，每个用 [`is_ip_unsafe`] 复检；任一命中内网即拒绝。
///
/// **DNS rebinding 防护**：攻击者控制 DNS 服务器先返回公网 IP（通过检查），
/// 后续查询切换为内网 IP（如 127.0.0.1）。本函数在解析后逐 IP 复检，拦截此类攻击。
///
/// # 返回
/// - `Ok(())`：所有 IP 地址均为公网地址
/// - `Err(PksError::ValidationError)`：存在内网地址或解析失败
pub fn resolve_and_validate(url: &str) -> PksResult<()> {
    // 1. 先文本层检查（防止进制 IP 绕过 DNS 层检查）
    validate_safe_url(url)?;

    // 2. 提取 host（域名或 IP）
    let url_lower = url.to_lowercase();
    let after_scheme = if url_lower.starts_with("http://") {
        &url[7..]
    } else {
        &url[8..]
    };
    let host = extract_host(after_scheme);

    // 3. 如果 host 本身就是 IP 地址，直接检查
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_ip_unsafe(ip) {
            return Err(PksError::ValidationError(format!(
                "IP 地址指向受限内网: {}",
                host
            )));
        }
        return Ok(());
    }

    // 4. DNS 解析：检查所有返回的 IP 地址
    let mut resolved = false;
    if let Ok(addrs) = (host as &str).to_socket_addrs() {
        for addr in addrs {
            resolved = true;
            if is_ip_unsafe(addr.ip()) {
                return Err(PksError::ValidationError(format!(
                    "DNS 解析返回受限内网地址: {} -> {}",
                    host,
                    addr.ip()
                )));
            }
        }
    }

    if !resolved {
        return Err(PksError::ValidationError(format!("DNS 解析失败: {}", host)));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn validate_safe_url_blocks_common_attacks() {
        // 回环地址
        assert!(validate_safe_url("http://localhost").is_err());
        assert!(validate_safe_url("http://127.0.0.1").is_err());
        assert!(validate_safe_url("http://0.0.0.0").is_err());
        assert!(validate_safe_url("http://[::1]").is_err());

        // 私有地址段
        assert!(validate_safe_url("http://10.0.0.1").is_err());
        assert!(validate_safe_url("http://192.168.1.1").is_err());
        assert!(validate_safe_url("http://172.16.0.1").is_err());

        // 云元数据服务
        assert!(validate_safe_url("http://169.254.169.254").is_err());

        // 内部域名后缀
        assert!(validate_safe_url("http://example.internal").is_err());
        assert!(validate_safe_url("http://svc.local").is_err());

        // 公网安全地址（应通过）
        assert!(validate_safe_url("http://example.com").is_ok());
        assert!(validate_safe_url("http://93.184.216.34").is_ok());
        assert!(validate_safe_url("https://api.github.com").is_ok());
    }

    #[test]
    fn validate_safe_url_blocks_whitespace_tricks() {
        // 前导空白
        assert!(validate_safe_url(" http://example.com").is_err());
        // 尾部空白
        assert!(validate_safe_url("http://example.com ").is_err());
        // 纯空白
        assert!(validate_safe_url("   ").is_err());
    }

    #[test]
    fn validate_safe_url_blocks_protocol_bypass() {
        // 非法协议
        assert!(validate_safe_url("ftp://example.com").is_err());
        assert!(validate_safe_url("file://localhost/etc/passwd").is_err());
        assert!(validate_safe_url("data://text/plain,hello").is_err());
    }

    #[test]
    fn validate_safe_url_blocks_mixed_case_protocol() {
        // 大小写混合协议
        assert!(validate_safe_url("HttP://example.com").is_err());
        assert!(validate_safe_url("HtTp://example.com").is_err());
        assert!(validate_safe_url("hTTP://example.com").is_err());
    }

    #[test]
    fn validate_safe_url_blocks_empty_and_invalid_urls() {
        assert!(validate_safe_url("").is_err());
        assert!(validate_safe_url("   ").is_err());
        assert!(validate_safe_url("https://").is_err());
        assert!(validate_safe_url("http://").is_err());
    }

    #[test]
    fn resolve_and_validate_dns_rebinding_protection() {
        // 使用 IP 地址代替域名，避免 DNS 解析依赖
        // 正常公网地址应通过
        assert!(resolve_and_validate("http://93.184.216.34").is_ok()); // example.com IP

        // 内网地址即使DNS rebinding也应被拦截
        assert!(resolve_and_validate("http://127.0.0.1").is_err());
        assert!(resolve_and_validate("http://192.168.1.1").is_err());

        // 注意：真实的DNS rebinding 测试需要网络访问和 mock DNS 服务器
        // 此测试验证基础逻辑，实际部署应在集成测试中验证
    }
}
