use super::*;
/// 从 URL 中提取 host 部分（去除 scheme、路径和端口）
///
/// 安全修复（SSRF-PORT）：原实现未剥离端口号，导致 `http://127.0.0.1:8080/`
/// 的 host 被提取为 `127.0.0.1:8080`，`check_ipv4` 因 `"1:8080"` 解析 u8 失败
/// 而返回 `None`，绕过了 SSRF 防护。此处剥离端口后，host = `127.0.0.1` 可被正确拦截。
pub fn extract_host(after_scheme: &str) -> &str {
    let after_scheme = after_scheme.trim_start_matches("www.");
    let host_end = after_scheme
        .find('/')
        .or_else(|| after_scheme.find('?'))
        .or_else(|| after_scheme.find('#'))
        .unwrap_or(after_scheme.len());
    let host_with_port = &after_scheme[..host_end];

    // 🟠-net_guard-1 修复：剥离 userinfo（`user:pass@host` → `host`）。
    // 防止 `http://evil:pass@127.0.0.1` 绕过 SSRF——不剥离时 host 含 `@`，
    // check_ipv4 解析失败返回 None，内网地址漏过。
    let host_with_port = match host_with_port.rfind('@') {
        Some(at) => &host_with_port[at + 1..],
        None => host_with_port,
    };

    // IPv6 方括号格式：[::1]:8080 → 提取括号内部分
    if host_with_port.starts_with('[')
        && let Some(end) = host_with_port.find(']')
    {
        return &host_with_port[1..end];
    }

    // IPv4 / 域名 + 端口：剥离最后一个 `:port`（仅当只有一个冒号时）
    // IPv6 无方括号的裸地址（如 ::1）含多个冒号，不会被误剥离
    if host_with_port.matches(':').count() == 1
        && let Some(colon_pos) = host_with_port.find(':')
    {
        return &host_with_port[..colon_pos];
    }

    host_with_port
}

/// 判定 host（字符串）是否为受限内网/回环/link-local（SSRF 防护文本层）。
pub fn is_unsafe_host(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.');

    // 百分号编码/反斜杠/zone-id：RFC 3986 host 不允许这些字符——reqwest 会
    // 原样交给 DNS/网关，属于解析层差分向量（%31%32%37.0.0.1、双重编码 %2531、
    // unicode 转义 \u0068、zone-id [::1%25eth0]），一律 fail-closed 拒绝。
    // 不做解码复检：解码一次挡不住双重编码，且编码 host 本身就是非法 URL。
    if host.contains('%') || host.contains('\\') {
        return true;
    }

    let host = host.trim_start_matches('[').trim_end_matches(']');

    // 回环域名
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.localdomain")
    {
        return true;
    }

    // IPv6 回环
    if is_localhost_ipv6(host) {
        return true;
    }

    // 内部域名后缀（host.localdomain：localdomain 与 local 同为 mDNS/内网解析域）
    if host.ends_with(".internal")
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with(".localdomain")
    {
        return true;
    }

    // --- BATCH11-🔴-4 审计备注（数值 IP 十进制/十六进制/八进制绕过） ---
    // 标准库 `IpAddr::parse` 只认四段点分十进制，不接受 inet_aton 风格表示：
    //   单段整数 `2130706433`（十进制）、`0x7f000001`（十六进制）、`017700000001`（八进制）
    //   简写 `127.1`、`192.168.1`、混合进制 `0x7F.0.0.1` / `0177.0.0.1`
    // 这些形式若不经 `parse_inet_aton_ipv4` 补解析，`check_ipv4` 因 parts.len()!=4 返回 None，
    // 导致 `is_unsafe_host` 误判为安全（漏过）。
    // 当前代码已修复：`parse_inet_aton_ipv4` 覆盖单段/两段/三段/四段及混合进制，
    // 与标准库 parse 形成互补。命中受限段即返回 true。
    if let Ok(ip) = host.parse::<IpAddr>()
        && is_ip_unsafe(ip)
    {
        return true;
    }
    if let Some(ip) = parse_inet_aton_ipv4(host)
        && is_ip_unsafe(IpAddr::V4(ip))
    {
        return true;
    }

    // 点分十进制 IPv4 私有/保留段（上面 inet_aton 已覆盖 4 段，此处保留为兜底）
    if let Some(true) = check_ipv4(host) {
        return true;
    }

    // 检查 IPv4 映射的 IPv6 地址 (::ffff:127.0.0.1, ::127.0.0.1 等)
    if is_ipv4_mapped_unsafe(host) {
        return true;
    }

    false
}

/// 检查 IPv6 localhost 的各种表示形式
fn is_localhost_ipv6(host: &str) -> bool {
    let host_lower = host.to_lowercase();
    matches!(
        host_lower.as_str(),
        "::1" | "::0:1" | "0::1" | "[::]" | "[::1]" | "[0::1]"
    )
}

/// 检查 IPv4 映射的 IPv6 地址中的不安全地址
///
/// 例如：::ffff:127.0.0.1（localhost）, ::ffff:192.168.1.1（私有地址）
///
/// --- BATCH11-🔴-5 审计备注（IPv4 映射 IPv6 ::ffff: 绕过） ---
/// 当前实现通过 `strip_prefix("::ffff:")` 和 `strip_prefix("::")` 提取内嵌 IPv4 部分，
/// 再经 `check_ipv4` 判定是否受限。覆盖点分十进制 IPv4 映射（::ffff:127.0.0.1）。
/// 注意：ipv6_embedded_ipv4() (同文件 146-155 行) 也处理 `::ffff:` 前缀，
/// 但仅在不安全时返回 Some(ipv4)，此处 is_ipv4_mapped_unsafe 是通用判定入口。
pub fn is_ipv4_mapped_unsafe(host: &str) -> bool {
    let lower = host.to_lowercase();

    // 移除 IPv6 括号
    let host = lower.trim_start_matches('[').trim_end_matches(']');

    // 检查各种 IPv4 映射格式
    let ipv4_part = host
        .strip_prefix("::ffff:")
        .or_else(|| host.strip_prefix("::"))
        .unwrap_or(host);

    if let Some(true) = check_ipv4(ipv4_part) {
        return true;
    }

    false
}

/// 检查 IPv4 简写形式的 localhost
#[allow(dead_code)]
fn is_ipv4_shorthand_localhost(host: &str) -> bool {
    matches!(host, "127" | "127.1" | "0" | "0.0" | "0.0.0")
}

