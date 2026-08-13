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
        if let Some(embedded) = ipv6_embedded_ipv4(&normalized_host)
            && check_ipv4(&embedded) == Some(true)
        {
            return Err(PksError::ValidationError(format!(
                "IPv6 地址嵌入的 IPv4 地址指向受限内网: {} (嵌入: {})",
                host, embedded
            )));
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
/// - `Ok(Vec<SocketAddr>)`：所有 IP 地址均为公网地址，返回解析结果供调用方直接连接
/// - `Err(PksError::ValidationError)`：存在内网地址或解析失败
///
/// 🟠-1 修复：返回解析到的 SocketAddr 列表，调用方用 IP 直接连接（IP pinning），
/// 避免 DNS rebinding TOCTOU（校验时解析到公网 IP，实际连接时 DNS 变指向内网）。
pub fn resolve_and_validate(url: &str) -> PksResult<Vec<std::net::SocketAddr>> {
    // 1. 先文本层检查（防止进制 IP 绕过 DNS 层检查）
    validate_safe_url(url)?;

    // 2. 提取 host（域名或 IP）+ 端口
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
        // 🟡-4 修复（API 一致性）：文档约定返回解析结果供调用方 IP pinning，
        // 原先对直接 IP 输入返回空 Vec，调用方拿不到可连接地址。补回该地址。
        return Ok(vec![std::net::SocketAddr::new(ip, 0)]);
    }

    // 4. DNS 解析：检查所有返回的 IP 地址，收集合法地址供调用方 pinning
    let mut safe_addrs = Vec::new();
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
            safe_addrs.push(addr);
        }
    }

    if !resolved {
        return Err(PksError::ValidationError(format!("DNS 解析失败: {}", host)));
    }

    Ok(safe_addrs)
}

/// 从数据库连接串提取 host。
///
/// 数据库连接串格式为 `scheme://[user[:password]@]host[:port][/database]`，
/// 与 HTTP URL 不同，它可能包含 userinfo（`user:password@`），导致 `extract_host`
/// 的端口剥离逻辑失效（`user:pw@host:5432` 含两个冒号）。本函数先剥离 userinfo，
/// 再剥离 port，返回裸 host。
///
/// 支持 IPv6（`[::1]:5432`）和 SQLite 文件路径（返回 None）。
///
/// # 示例
/// ```
/// # use pks_db::net_guard::extract_db_host;
/// assert_eq!(extract_db_host("postgres://admin:pw@10.0.0.1:5432/erp"), Some("10.0.0.1".into()));
/// assert_eq!(extract_db_host("mysql://root@db.example.com:3306/log"), Some("db.example.com".into()));
/// assert_eq!(extract_db_host("sqlite:///path/to/db.sqlite"), None);
/// ```
pub fn extract_db_host(conn_str: &str) -> Option<String> {
    let trimmed = conn_str.trim();

    // SQLite 是文件路径，没有网络 host
    let lower = trimmed.to_lowercase();
    if lower.starts_with("sqlite://") || lower.starts_with("sqlite:") {
        return None;
    }

    // 剥离 scheme
    let after_scheme = trimmed.split_once("://").map(|(_, rest)| rest)?;
    // 剥离 path / query / fragment
    let authority = after_scheme
        .split_once('/')
        .map(|(auth, _)| auth)
        .unwrap_or(after_scheme);
    let authority = authority
        .split_once('?')
        .map(|(auth, _)| auth)
        .unwrap_or(authority);

    // 剥离 userinfo（user[:password]@host）
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);

    // IPv6 方括号格式：[::1]:5432
    if let Some(rest) = host_port.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        return Some(rest[..end].to_string());
    }

    // 剥离端口（裸 IPv4 / 域名：最后一个 `:port`）。
    // 注意：此处的 host_port 不再含 userinfo（已剥离），故最多一个冒号（端口分隔符）。
    let host = host_port
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port);

    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// 校验数据库连接的目标 host 是否安全（非内网/回环/云元数据）。
///
/// 与 [`resolve_and_validate`] 同等深度：先文本层检查（`is_unsafe_host`），
/// 再 DNS 解析所有返回 IP 逐个 `is_ip_unsafe`（DNS rebinding 防护）。
///
/// 用于 `/api/import/preview`、`/api/import/execute`、`/api/foreign/register`
/// 等数据库直连入口点的 SSRF 防护。
///
/// # 返回
/// - `Ok(())`：host 为公网地址
/// - `Err`：指向内网/回环/云元数据，或 DNS 解析失败
pub fn validate_db_host(host: &str) -> PksResult<()> {
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        return Err(PksError::ValidationError("数据库 host 为空".into()));
    }

    // 1. 文本层检查：拦截内网域名、私有段 IP、云元数据、link-local
    if is_unsafe_host(host) {
        return Err(PksError::ValidationError(format!(
            "数据库主机指向受限内网地址: {}",
            host
        )));
    }

    // 2. IPv6 特殊处理（规范化 + IPv4 映射地址检查）
    if host.contains(':') {
        let normalized = normalize_ipv6(host);
        if is_unsafe_ipv6(&normalized) {
            return Err(PksError::ValidationError(format!(
                "数据库主机 IPv6 指向受限内网: {}",
                host
            )));
        }
        if is_ipv4_mapped_unsafe(host) {
            return Err(PksError::ValidationError(format!(
                "数据库主机 IPv6 映射内网地址: {}",
                host
            )));
        }
        // 合法 IPv6 直接放行（文本层已过）
        return Ok(());
    }

    // 3. 若 host 本身就是 IP 地址，直接判定
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_ip_unsafe(ip) {
            return Err(PksError::ValidationError(format!(
                "数据库 IP 指向受限内网: {}",
                host
            )));
        }
        return Ok(());
    }

    // 4. DNS 解析：检查所有返回的 IP（DNS rebinding 防护）
    let mut resolved = false;
    if let Ok(addrs) = (host, 0u16).to_socket_addrs() {
        for addr in addrs {
            resolved = true;
            if is_ip_unsafe(addr.ip()) {
                return Err(PksError::ValidationError(format!(
                    "数据库主机 DNS 解析返回受限内网地址: {} -> {}",
                    host,
                    addr.ip()
                )));
            }
        }
    }

    if !resolved {
        return Err(PksError::ValidationError(format!(
            "数据库主机 DNS 解析失败: {}",
            host
        )));
    }

    Ok(())
}

/// 校验数据库连接串的目标 host 是否安全。
///
/// 等价于 `extract_db_host(conn_str)` → `validate_db_host(host)`。
/// SQLite 连接串（无 host）直接放行。
pub fn validate_db_conn_str(conn_str: &str) -> PksResult<()> {
    match extract_db_host(conn_str) {
        Some(host) => validate_db_host(&host),
        None => Ok(()), // SQLite 等本地文件连接串无网络 host
    }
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

    #[test]
    fn extract_db_host_handles_userinfo() {
        // 标准含 userinfo 的连接串（两个冒号：password 与 port 分隔）
        assert_eq!(
            extract_db_host("postgres://admin:secret@10.0.0.1:5432/erp"),
            Some("10.0.0.1".into())
        );
        // 仅用户名（无密码）
        assert_eq!(
            extract_db_host("mysql://root@db.example.com:3306/log"),
            Some("db.example.com".into())
        );
        // 无 userinfo、无端口
        assert_eq!(
            extract_db_host("postgres://db.example.com/erp"),
            Some("db.example.com".into())
        );
        // 无 userinfo、有端口
        assert_eq!(
            extract_db_host("mysql://db.example.com:3306/log"),
            Some("db.example.com".into())
        );
        // IPv6 方括号格式
        assert_eq!(
            extract_db_host("postgres://u:p@[2001:db8::1]:5432/db"),
            Some("2001:db8::1".into())
        );
        // SQLite 文件路径 → None
        assert_eq!(extract_db_host("sqlite:///path/to/db.sqlite"), None);
        assert_eq!(extract_db_host("sqlite::memory:"), None);
        // 带 query 参数
        assert_eq!(
            extract_db_host("postgres://u:p@host.example.com:5432/db?sslmode=require"),
            Some("host.example.com".into())
        );
    }

    #[test]
    fn validate_db_host_blocks_internal() {
        // 回环
        assert!(validate_db_host("127.0.0.1").is_err());
        assert!(validate_db_host("localhost").is_err());
        assert!(validate_db_host("0.0.0.0").is_err());
        // 私有段
        assert!(validate_db_host("10.0.0.1").is_err());
        assert!(validate_db_host("192.168.1.1").is_err());
        assert!(validate_db_host("172.16.0.1").is_err());
        // 云元数据 / link-local
        assert!(validate_db_host("169.254.169.254").is_err());
        // 内部域名后缀
        assert!(validate_db_host("db.internal").is_err());
        assert!(validate_db_host("cache.local").is_err());
        // 空 host
        assert!(validate_db_host("").is_err());
        assert!(validate_db_host("   ").is_err());
    }

    #[test]
    fn validate_db_host_allows_public_ip() {
        // 公网 IP 应通过（不依赖 DNS）
        assert!(validate_db_host("8.8.8.8").is_ok()); // Google DNS
        assert!(validate_db_host("93.184.216.34").is_ok()); // example.com
    }

    #[test]
    fn validate_db_conn_str_end_to_end() {
        // 内网 host（含完整连接串）→ 拦截
        assert!(validate_db_conn_str("postgres://admin:pw@127.0.0.1:5432/erp").is_err());
        assert!(validate_db_conn_str("mysql://root:pw@10.0.0.1:3306/log").is_err());
        assert!(validate_db_conn_str("postgres://user:pw@169.254.169.254:5432/cloud").is_err());

        // 公网 host → 放行
        assert!(validate_db_conn_str("postgres://admin:pw@8.8.8.8:5432/erp").is_ok());

        // SQLite → 无 host，放行
        assert!(validate_db_conn_str("sqlite:///path/to/db.sqlite").is_ok());
    }

    /// 🔴-4 回归：IPv4 非点分四段表示形式（简写/十进制/十六进制/八进制）应被拦截。
    /// 这些形式此前让 `check_ipv4` 因 parts.len() != 4 返回 None 而漏过 SSRF 防护。
    #[test]
    fn validate_safe_url_blocks_ipv4_shorthand() {
        // 点分简写：127.1 → 127.0.0.1（回环）
        assert!(
            validate_safe_url("http://127.1").is_err(),
            "127.1 简写应拦截"
        );
        assert!(
            validate_safe_url("http://127.0.1").is_err(),
            "127.0.1 简写应拦截"
        );
        // 十进制整数：2130706433 → 127.0.0.1
        assert!(
            validate_safe_url("http://2130706433").is_err(),
            "十进制整数 2130706433 应拦截"
        );
        // 十六进制：0x7f000001 → 127.0.0.1
        assert!(
            validate_safe_url("http://0x7f000001").is_err(),
            "十六进制 0x7f000001 应拦截"
        );
    }

    /// 🟡-4 回归：resolve_and_validate 对直接 IP 输入应返回非空 SocketAddr（供 pinning），
    /// 不再返回空 Vec。
    #[test]
    fn resolve_and_validate_returns_pinned_addr_for_direct_ip() {
        let addrs = resolve_and_validate("http://93.184.216.34").unwrap();
        assert!(
            !addrs.is_empty(),
            "直接 IP 输入应返回非空地址列表供调用方 pinning"
        );
        assert_eq!(addrs[0].ip().to_string(), "93.184.216.34");
    }
}
