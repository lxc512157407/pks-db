//! SSRF 防护 — 出站 URL 安全校验
//!
//! 拦截对内网地址、云元数据服务（如 169.254.169.254）、本地回环的出站请求。
//! 在发起任何用户可控的 HTTP/TCP 请求前调用 [`validate_safe_url`]。
//!
//! 修复 A-72 / A-76 / A-84-1：3 处同源 SSRF 漏洞统一收敛至此。

use crate::error::{PksError, PksResult};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};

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

    let url = trimmed_url;

    // 0.6. 检查URL编码绕过（简单的百分号编码检测）
    if url.contains('%') {
        return Err(PksError::ValidationError(format!(
            "URL 包含编码字符（可能的编码绕过）: {}",
            url
        )));
    }

    // 1. scheme 校验（大小写不敏感：RFC 规定 scheme 大小写等价，
    //    reqwest/getaddrinfo 按不敏感解析；原实现只认 4 种精确串，会误拒
    //    `HttP://api.openai.com` 等合法安全 URL）
    let lower = url.to_ascii_lowercase();
    let rest = if lower.strip_prefix("https://").is_some() {
        // "https://" 为 8 个 ASCII 字节，lower 匹配则 url 前 8 字节即其大小写变体
        &url[8..]
    } else if lower.strip_prefix("http://").is_some() {
        &url[7..]
    } else {
        return Err(PksError::ValidationError(format!(
            "URL 必须以 http:// 或 https:// 开头（仅小写）: {}",
            url
        )));
    };

    // 2. 提取 host（authority 段，去掉 userinfo@ 与 :port）
    let host = extract_host(rest);
    if host.is_empty() {
        return Err(PksError::ValidationError(format!("URL host 为空: {}", url)));
    }

    // 3. 检查并拒绝 IPv4 十进制/十六进制/八进制表示法
    if is_numeric_ip_representation(host) {
        return Err(PksError::ValidationError(format!(
            "URL 使用数值 IP 表示法（绕过防护）: {}",
            url
        )));
    }

    // 4. 去掉 IPv6 方括号
    let host = host.trim_start_matches('[').trim_end_matches(']');

    // 4.0.5 ROUND-25 修复：规范化点尾（FQDN 根标记 "."）。
    // 多数解析器（getaddrinfo / reqwest / hyper）视 "127.0.0.1." 等价 "127.0.0.1"，
    // 不剥离会让点尾 IPv4 拆出 5 段（末段为空）绕过 check_ipv4 的恰好 4 段校验，
    // 也绕过 is_numeric_ip_representation —— 即 SSRF 绕过（如 "169.254.169.254." 达云元数据）。
    // 剥离点尾让过滤器看到与解析器一致的归一化主机名。
    let host = host.trim_end_matches('.');

    // 4.1. 检查 IPv6 zone ID（%符号）
    if host.contains('%') {
        return Err(PksError::ValidationError(format!(
            "URL 使用 IPv6 zone ID（绕过防护）: {}",
            url
        )));
    }

    // 4.5. 检查 IPv4 映射的 IPv6 地址（如 ::127.0.0.1, ::192.168.1.1）
    if is_ipv4_mapped_unsafe(host) {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网/回环地址（IPv4 映射 IPv6）: {}",
            url
        )));
    }

    // 5. 规范化 IPv6 地址（压缩形式可能隐藏 localhost）
    let normalized_host = normalize_ipv6(host);

    // 5.1 IPv4-mapped / IPv4-compatible IPv6 的「十六进制冒号」形式
    //     （如 [::ffff:7f00:1] = localhost, [::ffff:a9fe:a9fe] = 云元数据 169.254.169.254）
    //     仅查点分后缀的 is_ipv4_mapped_unsafe 漏检；此处规范化后提取内嵌 IPv4 复用 check_ipv4。
    if let Some(embedded) = ipv6_embedded_ipv4(&normalized_host)
        && check_ipv4(&embedded) == Some(true)
    {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网/回环地址（IPv6 内嵌 IPv4）: {}",
            url
        )));
    }

    if is_unsafe_host(&normalized_host) {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网/回环地址: {}",
            url
        )));
    }
    Ok(())
}

/// 在 [`validate_safe_url`] 文本防护之上，对 host 做 DNS 解析并逐 IP 复检，堵 DNS rebinding。
///
/// 流程：先 `validate_safe_url`（拦文本层绕过——进制 IP、IPv4 映射 IPv6、`.local` 后缀等），
/// 再把 host 解析为 IP，每个用 [`is_ip_unsafe`] 复检；任一命中内网即拒绝。
///
/// **已知限制（TOCTOU）**：解析与实际连接之间存在窗口（解析时合法、连接时被改）。
/// 彻底修复需把已校验 IP 固定进连接（自定义 `connect` / reqwest `resolve`），属后续工作。
/// 本函数覆盖最常见的 rebinding（解析阶段即拦截）。
pub fn resolve_and_validate(url: &str) -> PksResult<()> {
    validate_safe_url(url)?;
    let lower = url.trim().to_ascii_lowercase();
    let rest = if lower.strip_prefix("https://").is_some() {
        &url.trim()[8..]
    } else {
        // validate_safe_url 已确保 scheme 合法；此处必为 http://
        &url.trim()[7..]
    };
    let raw_host = extract_host(rest);
    // 去方括号（IPv6 字面量），与 validate_safe_url 内部一致
    let host = raw_host.trim_start_matches('[').trim_end_matches(']');

    // host 已是 IP 字面量时直接判定（validate_safe_url 已过滤不安全者，此处双保险且跳过 DNS）
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_ip_unsafe(ip) {
            return Err(PksError::ValidationError(format!(
                "URL 指向受限地址 {}（IP 字面量复检）: {}",
                ip, url
            )));
        }
        return Ok(());
    }

    // 域名：DNS 解析后逐 IP 复检（端口仅用于触发解析，取 scheme 默认值）
    let port: u16 = if lower.starts_with("https://") {
        443
    } else {
        80
    };
    match (host, port).to_socket_addrs() {
        Ok(addrs) => {
            let mut resolved = false;
            for addr in addrs {
                resolved = true;
                if is_ip_unsafe(addr.ip()) {
                    return Err(PksError::ValidationError(format!(
                        "URL 解析到受限内网地址 {}（DNS rebinding 防护）: {}",
                        addr.ip(),
                        url
                    )));
                }
            }
            if !resolved {
                return Err(PksError::ValidationError(format!(
                    "URL host 无 DNS 记录: {}",
                    url
                )));
            }
            Ok(())
        }
        Err(e) => Err(PksError::ValidationError(format!(
            "URL DNS 解析失败 {}: {}",
            url, e
        ))),
    }
}

/// 判定已解析的 IP 是否指向受限内网/回环/link-local（DNS rebinding 防护层）。
/// 语义对齐 [`is_unsafe_host`] / [`check_ipv4`] / [`is_unsafe_ipv6`]，但作用于 `IpAddr`。
fn is_ip_unsafe(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_ipv4_unsafe_addr(v4),
        IpAddr::V6(v6) => is_ipv6_unsafe_addr(&v6),
    }
}

fn is_ipv4_unsafe_addr(v4: Ipv4Addr) -> bool {
    let [a, _b, _c, _d] = v4.octets();
    v4.is_loopback() // 127.0.0.0/8
        || v4.is_unspecified() // 0.0.0.0
        || v4.is_private() // 10 / 172.16-31 / 192.168
        || v4.is_link_local() // 169.254（含云元数据 169.254.169.254）
        || a == 0 // 0.0.0.0/8 本网络（std is_unspecified 仅判全 0）
}

fn is_ipv6_unsafe_addr(v6: &Ipv6Addr) -> bool {
    if v6.is_loopback() || v6.is_unspecified() {
        return true;
    }
    let s = v6.segments();
    // fe80::/10 链路本地（含云元数据风险）
    if (s[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // fc00::/7 唯一本地 ULA（= IPv4 RFC1918 私有段）
    if (s[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    // ::ffff:a.b.c.d IPv4 映射：o[10..12] == 0xffff，内嵌 IPv4 复用 IPv4 判定
    let o = v6.octets();
    if o[0..10].iter().all(|&x| x == 0) && o[10] == 0xff && o[11] == 0xff {
        let embedded = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
        if is_ipv4_unsafe_addr(embedded) {
            return true;
        }
    }
    false
}

/// 检查是否为数值 IP 表示法（十进制、十六进制、八进制）
/// 这些表示法可以用来绕过点分十进制检查
fn is_numeric_ip_representation(host: &str) -> bool {
    // 纯数字（十进制 IP）
    if host.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }

    // 十六进制 (0x...)
    if host.starts_with("0x") || host.starts_with("0X") {
        return true;
    }

    // 八进制 (0...) - 需要更严格的检查
    if host.starts_with('0') && host.len() > 1 {
        let rest = &host[1..];
        // 如果其余部分全是数字，可能是八进制
        if rest.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }

    // 混合格式检查 (如 0x7F.0.0.1)
    if host.contains('.') {
        // 分割成部分
        let parts: Vec<&str> = host.split('.').collect();
        // 如果不是4部分，肯定不是正常的IP格式
        if parts.len() == 4 {
            // 检查是否有任何部分包含十六进制或八进制表示
            for part in parts {
                if part.starts_with("0x") || part.starts_with("0X") {
                    return true;
                }
                // 检查是否为八进制（0开头且长度>1）
                if part.starts_with('0')
                    && part.len() > 1
                    && part.chars().skip(1).all(|c| c.is_ascii_digit())
                {
                    return true;
                }
            }
        }
    }

    false
}

/// 规范化 IPv6 地址（展开压缩形式）
/// 例如：[::0:1] -> [0:0:0:0:0:0:0:1]
fn normalize_ipv6(host: &str) -> String {
    // 如果不是 IPv6（不包含冒号），直接返回
    if !host.contains(':') {
        return host.to_string();
    }

    // 如果没有 :: 压缩，直接返回
    if !host.contains("::") {
        return host.to_string();
    }

    // IPv6 应该有 8 段，用 7 个冒号分隔
    // :: 表示缺失的段，需要补充
    let parts: Vec<&str> = host.split("::").collect();
    if parts.len() != 2 {
        // 如果 :: 出现多次或格式异常，保守处理
        return host.to_string();
    }

    let left_parts: Vec<&str> = parts[0].split(':').filter(|s| !s.is_empty()).collect();
    let right_parts: Vec<&str> = parts[1].split(':').filter(|s| !s.is_empty()).collect();

    // Bug fix: 防止 usize 下溢 — 如果总段数超过 8，返回原始字符串
    let total_segments = left_parts.len() + right_parts.len();
    if total_segments > 8 {
        return host.to_string();
    }
    let missing_segments = 8 - total_segments;

    // 构建完整的 IPv6 地址
    let mut result = String::new();

    // 添加左边部分
    for (i, part) in left_parts.iter().enumerate() {
        if i > 0 {
            result.push(':');
        }
        result.push_str(part);
    }

    // 添加缺失的 0 段
    for i in 0..missing_segments {
        if !result.is_empty() || i > 0 {
            result.push(':');
        }
        result.push('0');
    }

    // 添加右边部分
    for part in right_parts.iter() {
        result.push(':');
        result.push_str(part);
    }

    // 如果结果是空字符串，返回原始
    if result.is_empty() {
        host.to_string()
    } else {
        result
    }
}

/// 从规范化后的 IPv6（8 段冒号分隔十六进制）提取内嵌的 IPv4。
///
/// 覆盖三类「十六进制冒号」形式 —— 这三类都不会被 `is_ipv4_mapped_unsafe`
/// （仅检测点分十进制后缀）捕获，是 SSRF 绕过的真实向量：
/// - IPv4-mapped `::ffff:xxxx:yyyy` → `[0,0,0,0,0,ffff,xxxx,yyyy]`
/// - IPv4-compatible（废弃但部分协议栈仍解析）`::xxxx:yyyy` → `[0,0,0,0,0,0,xxxx,yyyy]`
/// - 6to4 `2002:xxxy:zzww::` → IPv4 编进 groups[1]:groups[2]，内嵌私有/回环即绕过
///
/// 返回点分十进制 IPv4 字符串，交由 `check_ipv4` 判定是否受限。
/// 非 8 段、或含非十六进制段（如点分后缀 `127.0.0.1`）返回 `None`，
/// 后者由 `is_ipv4_mapped_unsafe` 单独覆盖。
fn ipv6_embedded_ipv4(normalized: &str) -> Option<String> {
    let groups: Vec<&str> = normalized.split(':').collect();
    if groups.len() != 8 {
        return None;
    }
    // 任一段非合法十六进制 → 整体放弃（保守返回 None，交回主流程）
    let nums: Vec<u16> = groups
        .iter()
        .map(|g| u16::from_str_radix(g, 16).ok())
        .collect::<Option<_>>()?;
    // 提取内嵌 IPv4 的两个 16 位段
    let (hi, lo) = if nums[0..5].iter().all(|&v| v == 0) && nums[5] == 0xffff {
        // IPv4-mapped ::ffff:xxxx:yyyy
        (nums[6], nums[7])
    } else if nums[0..6].iter().all(|&v| v == 0) && (nums[6] != 0 || nums[7] != 0) {
        // IPv4-compatible ::xxxx:yyyy（已排除 ::ffff:mapped 与全零 ::）
        (nums[6], nums[7])
    } else if nums[0] == 0x2002 {
        // 6to4 2002:xxxy:zzww::  —— 把 IPv4 X.Y.Z.W 编进 groups[1]:groups[2]，
        // 路由时封装回该 IPv4；内嵌私有/回环/链路本地即 SSRF 绕过（与 mapped/compatible 同类）。
        // 公网 IPv4 的 6to4 由调用方 check_ipv4 判定为 Some(false) 而放行，不误伤。
        (nums[1], nums[2])
    } else {
        return None;
    };
    Some(format!(
        "{}.{}.{}.{}",
        (hi >> 8) & 0xff,
        hi & 0xff,
        (lo >> 8) & 0xff,
        lo & 0xff
    ))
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

    // 回环 / 未指定（增强 IPv6 检查）
    if is_localhost_ipv6(&h) || matches!(h.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0") {
        return true;
    }

    // IPv6 受限段：:: 未指定 / fe80::/10 链路本地 / fc00::/7 唯一本地
    // （IPv4 的 0.0.0.0、169.254/16、RFC1918 已拦，此为它们的 IPv6 对应段，须同等拦截）
    if is_unsafe_ipv6(&h) {
        return true;
    }

    // 检查 IPv4 缩写形式（如 127.1, 127.0.1 等）
    if is_ipv4_shorthand_localhost(&h) {
        return true;
    }

    // 点分十进制 IPv4 私有/保留段
    if let Some(true) = check_ipv4(&h) {
        return true;
    }

    // 内网域名后缀（修复Bug #4: 添加.localdomain）
    if h.ends_with(".internal")
        || h.ends_with(".local")
        || h.ends_with(".localhost")
        || h.ends_with(".localdomain")
    {
        return true;
    }

    false
}

/// 检查是否为 localhost 的 IPv6 变体
/// 包括各种压缩形式：::1, ::0:1, 0:0::0:0:0:0:0:1 等
fn is_localhost_ipv6(host: &str) -> bool {
    // 标准 ::1
    if host == "::1" {
        return true;
    }

    // 检查 IPv4 映射的 IPv6 地址 (::ffff:127.0.0.1, ::127.0.0.1 等)
    if is_ipv4_mapped_unsafe(host) {
        return true;
    }

    // 去掉前导零并重新检查
    let stripped_host = host
        .split(':')
        .map(|part| {
            if part.is_empty() {
                String::new()
            } else {
                // 尝试解析为数字以去掉前导零
                part.parse::<u128>()
                    .ok()
                    .map(|n| n.to_string())
                    .unwrap_or(part.to_string())
            }
        })
        .collect::<Vec<_>>()
        .join(":");

    if stripped_host == "::1" || stripped_host == "0::1" {
        return true;
    }

    // 规范化后检查
    let normalized = normalize_ipv6(host);

    // 再次去掉规范化结果的前导零
    let normalized_stripped = normalized
        .split(':')
        .map(|part| {
            if part.is_empty() {
                String::new()
            } else {
                part.parse::<u128>()
                    .ok()
                    .map(|n| n.to_string())
                    .unwrap_or(part.to_string())
            }
        })
        .collect::<Vec<_>>()
        .join(":");

    // 检查标准化的 localhost 格式
    let localhost_patterns = vec![
        "0:0:0:0:0:0:0:1",   // 完整形式
        "::1",               // 压缩形式
        "0:0:0:0:0:0:0:0:1", // 额外段
    ];

    for pattern in localhost_patterns {
        if normalized_stripped == pattern || normalized == pattern {
            return true;
        }
    }

    // 检查是否主要是 0 且以 1 结尾
    if normalized.ends_with(":1") || normalized.ends_with(":0:1") {
        // 统计非零段
        let parts: Vec<&str> = normalized.split(':').collect();
        let non_zero_count = parts.iter().filter(|p| **p != "0").count();

        // 如果只有最后一段是 1，其他都是 0，那就是 localhost
        if non_zero_count == 1 && parts.last().map(|p| *p == "1").unwrap_or(false) {
            return true;
        }
    }

    false
}

/// 检查是否为 IPv4 映射的 IPv6 不安全地址
/// 例如：::ffff:127.0.0.1（localhost）, ::ffff:192.168.1.1（私有地址）
fn is_ipv4_mapped_unsafe(host: &str) -> bool {
    // 检查各种 IPv4 映射不安全地址格式
    // 首先检查是否包含任何 IPv4 地址模式
    if !host.contains('.') {
        return false;
    }

    // 提取可能的 IPv4 地址部分
    let ipv4_part = if host.contains("::ffff:") || host.contains("::FFFF:") {
        // ::ffff:192.168.1.1 格式
        host.split("::ffff:")
            .last()
            .or_else(|| host.split("::FFFF:").last())
    } else if host.starts_with("::") && !host.contains("::ffff:") && !host.contains("::FFFF:") {
        // ::192.168.1.1 格式
        host.strip_prefix("::")
    } else {
        // 检查 0:0:0:0:0:ffff:192.168.1.1 格式
        let parts: Vec<&str> = host.split(':').collect();
        if parts.len() >= 2 {
            parts.last().copied()
        } else {
            None
        }
    };

    if let Some(ipv4) = ipv4_part {
        // 检查提取的 IPv4 是否为不安全地址
        if let Some(true) = check_ipv4(ipv4) {
            return true;
        }
        // 特别检查 localhost 相关的地址
        if ipv4.starts_with("127.") || ipv4 == "127.0.0.1" {
            return true;
        }
    }

    false
}

/// 检查是否为 IPv4 缩写形式的 localhost
/// 例如：127.1, 127.0.1, 127.1.1 等
/// 这些缩写形式在某些系统中会被解析为 127.0.0.1
fn is_ipv4_shorthand_localhost(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();

    // 检查是否是 127.x 的缩写形式（少于4段）
    if parts.len() < 4 && !parts.is_empty() {
        // 检查第一段是否是 127
        if parts.first().and_then(|s| s.parse::<u8>().ok()) == Some(127) {
            return true;
        }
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

/// 判定规范化后的 IPv6（8 段冒号分隔十六进制，由 `normalize_ipv6` 展开 `::` 后输出）
/// 是否落在受限段——这些是 IPv4 已拦截段的 IPv6 对应，原实现漏检导致 SSRF 绕过：
///
/// - 全零 `::`（未指定，= IPv4 `0.0.0.0`，后者已在 `is_unsafe_host` 拦截）
/// - `fe80::/10`（链路本地，= IPv4 `169.254.0.0/16`，含云元数据风险）
/// - `fc00::/7`（唯一本地 ULA，= IPv4 RFC1918 私有段 `10/172.16-31/192.168`）
///
/// 回环 `::1` 与 IPv4-mapped/compatible 由 `is_localhost_ipv6` / `ipv6_embedded_ipv4` 覆盖。
/// 非 8 段（非 IPv6 或含点分内嵌后缀）返回 `false`，交回主流程分别处理。
fn is_unsafe_ipv6(normalized: &str) -> bool {
    let groups: Vec<u16> = normalized
        .split(':')
        .map(|g| u16::from_str_radix(g, 16).ok())
        .collect::<Option<_>>()
        .unwrap_or_default();
    if groups.len() != 8 {
        return false;
    }
    // :: 未指定（全零）
    if groups.iter().all(|&v| v == 0) {
        return true;
    }
    let g0 = groups[0];
    // fe80::/10：前 10 位 = 1111111010（覆盖 0xfe80..=0xfebf）
    if g0 >> 6 == 0x3fa {
        return true;
    }
    // fc00::/7：前 7 位 = 1111110（覆盖 0xfc00..=0xfdff，含 fd00:: 常见 ULA 分配）
    if g0 >> 9 == 0x7e {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_ip_unsafe_flags_internal_and_allows_public() {
        // IPv4 受限
        assert!(is_ip_unsafe("127.0.0.1".parse().unwrap()));
        assert!(is_ip_unsafe("10.0.0.1".parse().unwrap()));
        assert!(is_ip_unsafe("192.168.1.1".parse().unwrap()));
        assert!(is_ip_unsafe("172.20.0.1".parse().unwrap()));
        assert!(is_ip_unsafe("169.254.169.254".parse().unwrap())); // 云元数据
        assert!(is_ip_unsafe("0.0.0.0".parse().unwrap()));
        // IPv4 公网安全
        assert!(!is_ip_unsafe("93.184.216.34".parse().unwrap())); // example.com
        assert!(!is_ip_unsafe("8.8.8.8".parse().unwrap()));
        // IPv6 受限
        assert!(is_ip_unsafe("::1".parse().unwrap()));
        assert!(is_ip_unsafe("::".parse().unwrap()));
        assert!(is_ip_unsafe("fe80::1".parse().unwrap())); // 链路本地
        assert!(is_ip_unsafe("fd00::1".parse().unwrap())); // ULA
        assert!(is_ip_unsafe("::ffff:169.254.169.254".parse().unwrap())); // 映射云元数据
        assert!(is_ip_unsafe("::ffff:127.0.0.1".parse().unwrap())); // 映射回环
        // IPv6 公网安全
        assert!(!is_ip_unsafe(
            "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
        ));
        assert!(!is_ip_unsafe("::ffff:93.184.216.34".parse().unwrap())); // 映射公网 IP 安全
    }

    #[test]
    fn resolve_and_validate_ip_literal_skips_dns() {
        // IP 字面量分支不走 DNS（无网络依赖）
        assert!(resolve_and_validate("http://127.0.0.1/x").is_err());
        assert!(resolve_and_validate("http://169.254.169.254/latest").is_err());
        assert!(resolve_and_validate("http://[::1]/").is_err());
        assert!(resolve_and_validate("http://[fe80::1]/").is_err());
        assert!(resolve_and_validate("http://[::ffff:127.0.0.1]/").is_err());
        // 公网 IP 字面量通过（不触发 DNS）
        assert!(resolve_and_validate("http://93.184.216.34/").is_ok());
    }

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

// ─── BugHunt-17 深度 SSRF 边界测试 ───

#[test]
#[allow(clippy::cognitive_complexity)]
fn bughunt17_ipv6_compression_bypass() {
    let ipv6_tricks = vec![
        "http://[::0:1]",
        "http://[0::1]",
        "http://[::127.0.0.1]",
        "http://[::ffff:127.0.0.1]",
        "http://[0:0::0:0:0:0:1]",
        "http://[0000::0001]",
    ];
    for url in ipv6_tricks {
        if validate_safe_url(url).is_ok() {
            panic!("SSRF 绕过: IPv6 压缩被接受: {}", url);
        }
    }
}

#[test]
#[allow(clippy::cognitive_complexity)]
fn bughunt17_ipv4_decimal_notation() {
    let decimal_tricks = vec![
        "http://2130706433",
        "http://3232235521",
        "http://2886729728",
        "http://0x7F000001",
        "http://017700000001",
        "http://0x7F.0.0.1",
    ];
    for url in decimal_tricks {
        if validate_safe_url(url).is_ok() {
            panic!("SSRF 绕过: IPv4 十进制被接受: {}", url);
        }
    }
}

#[test]
#[allow(clippy::cognitive_complexity)]
fn bughunt17_protocol_bypass() {
    let protocol_tricks = vec![
        "ftp://127.0.0.1",
        "file:///etc/passwd",
        "file://localhost/etc/passwd",
        "gopher://127.0.0.1",
        "dict://127.0.0.1",
    ];
    for url in protocol_tricks {
        if validate_safe_url(url).is_ok() {
            panic!("SSRF 绕过: 协议被接受: {}", url);
        }
    }
}

#[test]
#[allow(clippy::cognitive_complexity)]
fn bughunt17_mixed_case_protocol() {
    let mixed_protocol = vec![
        "HTTP://127.0.0.1",
        "HtTp://127.0.0.1",
        "hTtP://127.0.0.1",
        "HTTPS://127.0.0.1",
        "HtTpS://127.0.0.1",
    ];
    for url in mixed_protocol {
        if validate_safe_url(url).is_ok() {
            panic!("SSRF 绕过: 大小写混合被接受: {}", url);
        }
    }
}

#[test]
#[allow(clippy::cognitive_complexity)]
fn bughunt17_empty_and_invalid_urls() {
    let invalid_urls = vec![
        "",
        " ",
        "  ",
        "http://",
        "http:// ",
        "http:///",
        "http://:8080",
    ];
    for url in invalid_urls {
        assert!(
            validate_safe_url(url).is_err(),
            "无效 URL 应被拒绝: '{}'",
            url
        );
    }
}
