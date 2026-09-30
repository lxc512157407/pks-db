//! SSRF 防护 — 出站 URL 安全校验
//!
//! 拦截对内网地址、云元数据服务（如 169.254.169.254）、本地回环的出站请求。
//! 在发起任何用户可控的 HTTP/TCP 请求前调用 [`validate_safe_url`]。
//!
//! 修复 A-72 / A-76 / A-84-1：3 处同源 SSRF 漏洞统一收敛至此。

use pks_common::error::{PksError, PksResult};
use crate::net_guard_core::{
    extract_host, is_ip_unsafe, is_ipv4_mapped_unsafe, is_unsafe_host, is_unsafe_ipv6,
    normalize_ipv6,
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
        return Err(PksError::ValidationError("URL is empty".into()));
    }

    // 0.5. 检查原始URL是否有前导或尾部空白（防止 trim 后绕过）
    if url != trimmed_url {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("URL has leading or trailing whitespace", &[]),
        ));
    }

    // 1. 协议检查：仅允许 http:// 和 https://
    let url_lower = trimmed_url.to_lowercase();
    if !url_lower.starts_with("http://") && !url_lower.starts_with("https://") {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("only http:// and https:// protocols are supported", &[]),
        ));
    }

    // （协议大小写：RFC 3986 scheme 大小写不敏感，上面 url_lower 判定即可——
    //  HttP://api.example.com 是合法安全 URL 不应误拒；受限目标的拦截与
    //  scheme 大小写无关，host 检查始终生效。）

    // 2. 提取 host 部分（去除 scheme 和路径）
    let after_scheme = if url_lower.starts_with("http://") {
        &trimmed_url[7..]
    } else {
        &trimmed_url[8..]
    };

    // 空协议后直接拒绝
    if after_scheme.is_empty() || after_scheme == "/" {
        return Err(PksError::ValidationError("missing host after scheme".into()));
    }

    let host = extract_host(after_scheme);

    // 2.6. host 字符合法性：含空白/控制字符（含 CR/LF/制表）的 host 一律拒绝。
    // `127.0.0.1 .evil.com`（空格分隔）、`host\r\n.evil.com`（CRLF 注入）等
    // 在 URL 层就是非法 host；放行后 http 客户端的宽容解析可能指向内网。
    if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("host contains whitespace or control characters: {0:?}", &[&format!("{:?}", host)])
        ));
    }

    // 2.7. 空 host（`http://:`、`http:///path`）拒绝。
    if host.is_empty() {
        return Err(PksError::ValidationError("host is empty".into()));
    }

    // 2.5. 去除尾部点号（防止 127.0.0.1. 绕过）
    let host = host.trim_end_matches('.');

    // 3. host 层检查：拦截内网域名、私有段 IP、云元数据服务
    if is_unsafe_host(host) {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("URL points to restricted intranet address: {0}", &[host]),
        ));
    }

    // 4. IPv6 特殊处理：优先用标准库 parse（覆盖 8 段完整、:: 压缩、前导零、
    // IPv4 后缀等全部合法书写——normalize_ipv6 的手写展开对这些形式会失败），
    // 解析成功即用 is_ipv6_unsafe_addr 的全量黑名单（含 6to4/Teredo/NAT64 解包）。
    if host.contains(':') {
        let bracketless = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bracketless.parse::<std::net::Ipv6Addr>() {
            let ip = std::net::IpAddr::V6(ip);
            if crate::net_guard_core::is_ip_unsafe(ip) {
                return Err(PksError::ValidationError(
                    pks_common::i18n::msg("IPv6 address points to restricted intranet: {0}", &[bracketless]),
                ));
            }
            // 公网 IPv6：parse 成功且黑名单未命中 → 放行（下面的文本层
            // 辅助检查针对的是 parse 不认的畸形形式）
            return Ok(());
        }

        // 4a. parse 不认（9 段、双 ::、非法段值等畸形形式）：fail-closed 直接
        // 拒绝——标准库 parser 覆盖全部合法 IPv6 书写，parse 失败的 host 交给
        // HTTP 客户端只会产生解析层差分（http 客户端宽容解析可能指向内网）。
        // 旧的文本层 normalize_ipv6/is_unsafe_ipv6 回退已被此规则取代。
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("IPv6 address malformed (unparseable): {0}", &[host]),
        ));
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
            return Err(PksError::ValidationError(
                pks_common::i18n::msg("IP address points to restricted intranet: {0}", &[&ip.to_string()]),
            ));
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
                return Err(PksError::ValidationError(
                    pks_common::i18n::msg(
                        "DNS resolution returned restricted intranet address: {0} -> {1}",
                        &[host, &addr.ip().to_string()],
                    ),
                ));
            }
            safe_addrs.push(addr);
        }
    }

    if !resolved {
        return Err(PksError::ValidationError(pks_common::i18n::msg("DNS resolution failed: {0}", &[host])));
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
/// # use pks_obs::net_guard::extract_db_host;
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
        return Err(PksError::ValidationError("database host is empty".into()));
    }

    // 1. 文本层检查：拦截内网域名、私有段 IP、云元数据、link-local
    if is_unsafe_host(host) {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("database host points to restricted intranet address: {0}", &[host])
        ));
    }

    // 2. IPv6 特殊处理（规范化 + IPv4 映射地址检查）
    // CR-2026-09-06-#7：IPv6 分支优先走 parse + is_ip_unsafe（与 HTTP 面
    // validate_safe_url 同一金标准，含 6to4/Teredo/NAT64 解包、fe80::/10
    // 位运算段判定）。文本层 contains 匹配对等价变体有盲区（非压缩
    // `0:0:0:0:0:ffff:127.0.0.1`、zone-id `fe80::1%eth0` 等）。
    // parse 失败的串（含 zone-id 等非标准形式）保留原文本层判定，
    // fail-closed 语义不变：文本层判不出的非标准形式由 DNS 解析段兜底。
    if host.contains(':') {
        let trimmed = host.trim_start_matches('[').trim_end_matches(']');
        // 上帝视角复核：原注释声称"parse 失败由 DNS 兜底"是错的——IPv6 分支
        // 自带 return，zone-id 串（fe80::1%eth0）parse 失败后直接落入文本层
        // contains 匹配（盲区）→ 静默放行。修复：剥离 zone-id 后重新 parse
        // （zone 只影响出接口选择，不影响地址段的安全性判定）。
        let addr_part = trimmed.split('%').next().unwrap_or(trimmed);
        if let Ok(ip) = addr_part.parse::<IpAddr>() {
            if is_ip_unsafe(ip) {
                return Err(PksError::ValidationError(
                    pks_common::i18n::msg("database host IPv6 points to restricted intranet: {0}", &[addr_part]),
                ));
            }
            return Ok(());
        }
        // 剥 zone 后仍 parse 不出的非标准形式：文本层判定，两道都不识别的
        // 形态拒绝（fail-closed）——原实现在这里静默 return Ok 是放行漏洞。
        let normalized = normalize_ipv6(host);
        if is_unsafe_ipv6(&normalized) || is_ipv4_mapped_unsafe(host) {
            return Err(PksError::ValidationError(
                pks_common::i18n::msg("database host IPv6 points to restricted intranet: {0}", &[host]),
            ));
        }
        // 括号剥过/zone 剥过仍无法判定为合法 IPv6 的串按未知主机处理：
        // 走 DNS 解析兜底（与域名同路径），解析失败 = 拒绝。
        if let Ok(addrs) = (addr_part, 0u16).to_socket_addrs()
            && addrs.count() > 0
        {
            // 已知可解析：逐 IP 复检
            for addr in (addr_part, 0u16)
                .to_socket_addrs()
                .into_iter()
                .flatten()
            {
                if is_ip_unsafe(addr.ip()) {
                    return Err(PksError::ValidationError(
                        pks_common::i18n::msg(
                            "database host IPv6 resolution returned restricted intranet address: {0} -> {1}",
                            &[host, &addr.ip().to_string()],
                        ),
                    ));
                }
            }
            return Ok(());
        }
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("database host IPv6 malformed: {0}", &[host]),
        ));
    }

    // 3. 若 host 本身就是 IP 地址，直接判定
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_ip_unsafe(ip) {
            return Err(PksError::ValidationError(
                pks_common::i18n::msg("database IP points to restricted intranet: {0}", &[&ip.to_string()]),
            ));
        }
        return Ok(());
    }

    // 4. DNS 解析：检查所有返回的 IP（DNS rebinding 防护）
    let mut resolved = false;
    if let Ok(addrs) = (host, 0u16).to_socket_addrs() {
        for addr in addrs {
            resolved = true;
            if is_ip_unsafe(addr.ip()) {
                return Err(PksError::ValidationError(
                    pks_common::i18n::msg(
                        "database host DNS resolution returned restricted intranet address: {0} -> {1}",
                        &[host, &addr.ip().to_string()],
                    ),
                ));
            }
        }
    }

    if !resolved {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("database host DNS resolution failed: {0}", &[host])
        ));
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
    fn validate_safe_url_accepts_mixed_case_protocol_for_safe_hosts() {
        // RFC 3986：scheme 大小写不敏感——安全 host 的混合大小写 scheme 不应误拒
        assert!(validate_safe_url("HttP://example.com").is_ok());
        assert!(validate_safe_url("HtTp://example.com").is_ok());
        assert!(validate_safe_url("hTTP://example.com").is_ok());
        // 但混合大小写 scheme 指向受限目标仍必须拦截
        assert!(validate_safe_url("HttP://127.0.0.1").is_err());
        assert!(validate_safe_url("hTtPs://[::1]/").is_err());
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

#[cfg(test)]
mod god_view_tests {
    use super::*;

    /// CR-2026-09-06-#7 上帝视角回归：zone-id 形态 fe80::1%eth0 在修复前
    /// parse 失败落入文本层 contains 匹配（fe80 不在匹配清单）→ 静默放行。
    /// 修复后：剥 zone-id 再 parse → is_ip_unsafe 判定 link-local → 拒绝。
    #[test]
    fn validate_db_host_rejects_ipv6_with_zone_id() {
        assert!(validate_db_host("fe80::1%eth0").is_err(), "zone-id link-local 必须被拒");
        assert!(validate_db_host("::1%lo").is_err(), "zone-id 回环必须被拒");
        assert!(validate_db_host("[fe80::1%eth0]").is_err(), "括号+zone 形态同样拒绝");
    }

    /// 非压缩等价变体（文本 contains 盲区）走 parse 路径。
    #[test]
    fn validate_db_host_rejects_ipv6_equivalent_variants() {
        assert!(validate_db_host("0:0:0:0:0:ffff:127.0.0.1").is_err());
        assert!(validate_db_host("0::ffff:7f00:1").is_err(), "映射回环十六进制段形式");
    }

    /// zone-id 任何形态一律拒绝（产品级策略，见 net_guard_core::is_unsafe_host
    /// 的 RFC 3986 差分向量注释）——包括公网段。本测试固化该语义：修复前
    /// 依赖文本层误打误撞，修复后 IPv6 分支剥 zone 判定（拒绝内网段）+
    /// 第 1 步 is_unsafe_host 拒绝一切 % 字符（含公网段），双保险。
    #[test]
    fn validate_db_host_rejects_all_zone_id_forms() {
        assert!(validate_db_host("fe80::1%eth0").is_err(), "zone-id link-local 必须被拒");
        assert!(validate_db_host("::1%lo").is_err(), "zone-id 回环必须被拒");
        assert!(validate_db_host("[fe80::1%eth0]").is_err(), "括号+zone 形态同样拒绝");
        assert!(
            validate_db_host("2606:4700:4700::1111%eth0").is_err(),
            "公网 zone-id 同样拒绝（RFC 3986 host 禁 %）"
        );
    }

    /// 合法公网 IPv6（无 zone）应放行（修复不误伤合法形态）。
    #[test]
    fn validate_db_host_allows_public_ipv6_plain() {
        assert!(validate_db_host("2606:4700:4700::1111").is_ok());
        assert!(validate_db_host("[2001:db8::1]").is_ok());
    }
}
