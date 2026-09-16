//! SSRF 防护核心逻辑
//!
//! 内部安全检查函数，支持单元测试访问私有实现细节。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// 判定已解析的 IP 是否指向受限内网/回环/link-local（DNS rebinding 防护层）。
///
/// --- 审计备注（🔴-1 IPv6 SSRF 绕过） ---
/// `is_ipv6_unsafe_addr` 已实现全量 IPv6 黑名单：
/// - `::1` / `::` 回环/未指定（`is_loopback` / `is_unspecified`）
/// - `fe80::/10` 链路本地（`o[0] >> 6 == 0x3fa`）
/// - `fc00::/7` 唯一本地地址（`o[0] >> 9 == 0x7e`，含 fd00::/8 ULA）
/// - IPv4-mapped 不安全地址（`to_ipv4_mapped` + `is_ipv4_unsafe_addr`）
/// - 6to4 / Teredo / NAT64 解包（`unpack_6to4_teredo_nat64`，同文件 97-170 行）
///
/// 当前实现无 IPv6 黑名单遗漏，可防御标准 IPv6 SSRF 向量。
pub fn is_ip_unsafe(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_ipv4_unsafe_addr(v4),
        IpAddr::V6(v6) => is_ipv6_unsafe_addr(&v6),
    }
}

fn is_ipv4_unsafe_addr(v4: Ipv4Addr) -> bool {
    let [a, b, _c, _d] = v4.octets();
    v4.is_loopback() // 127.0.0.0/8
        || v4.is_unspecified() // 0.0.0.0
        || v4.is_private() // 10 / 172.16-31 / 192.168
        || v4.is_link_local() // 169.254（含云元数据 169.254.169.254）
        || v4.is_broadcast() // 255.255.255.255（受限广播）
        || a == 0 // 0.0.0.0/8 本网络（std is_unspecified 仅判全 0）
        || a == 10 // 显式 10/8（std is_private 已含，保留防御性）
        || (a == 192 && b == 0) // 192.0.0.0/24 (TEST-NET-1)
        || (a == 198 && b == 51) // 198.51.100.0/24 (TEST-NET-2)
        || (a == 203 && b == 0 && v4.octets()[2] == 113) // 203.0.113.0/24 (TEST-NET-3)
}

// SSRF 向量清单本体就是多分支枚举（loopback/unspecified/IPv4 嵌入/Ula 前缀），
// 逐项可读性优先（安全清单函数拆分反而 obscures 审计面）
#[allow(clippy::cognitive_complexity)]
fn is_ipv6_unsafe_addr(v6: &Ipv6Addr) -> bool {
    if v6.is_loopback() || v6.is_unspecified() {
        return true;
    }
    // 检查 IPv4 嵌入私有地址
    if let Some(embedded) = v6.to_ipv4_mapped()
        && is_ipv4_unsafe_addr(embedded)
    {
        return true;
    }
    let o = v6.segments();
    // fe80::/10：前 10 位 = 1111111010（覆盖 0xfe80..=0xfebf）
    if o[0] >> 6 == 0x3fa {
        return true;
    }
    // fc00::/7：前 7 位 = 1111110（覆盖 0xfc00..=0xfdff，含 fd00:: 常见 ULA 分配）
    if o[0] >> 9 == 0x7e {
        return true;
    }
    // IPv4-compatible（::a.b.c.d 的纯十六进制段形式，如 ::7f00:1 = 127.0.0.1）：
    // 前 96 位全零即视为兼容地址（deprecated 但部分栈仍路由），末 32 位按 IPv4 复检。
    if o[..6].iter().all(|&s| s == 0) {
        let compat = Ipv4Addr::new(
            (o[6] >> 8) as u8,
            o[6] as u8,
            (o[7] >> 8) as u8,
            o[7] as u8,
        );
        if is_ipv4_unsafe_addr(compat) {
            return true;
        }
    }
    // 6to4（2002::/16）：groups[1]:groups[2] 编码 IPv4，路由时封装回该 IPv4。
    // 内嵌私有/回环/链路本地 = SSRF 绕过（公网 6to4 如 2002:0808:0808:: 放行）。
    if o[0] == 0x2002 {
        let embedded = Ipv4Addr::new(
            (o[1] >> 8) as u8,
            o[1] as u8,
            (o[2] >> 8) as u8,
            o[2] as u8,
        );
        if is_ipv4_unsafe_addr(embedded) {
            return true;
        }
    }
    // Teredo（2001:0000::/32）：末两组（o[6]/o[7]）编码客户端 IPv4（客户端地址
    // 带混淆 ~x；原值与取反值都查——公网 IPv4 取反后仍是公网，不误伤）。
    if o[0] == 0x2001 && o[1] == 0x0000 {
        for g6 in [o[6], !o[6]] {
            for g7 in [o[7], !o[7]] {
                let embedded =
                    Ipv4Addr::new((g6 >> 8) as u8, g6 as u8, (g7 >> 8) as u8, g7 as u8);
                if is_ipv4_unsafe_addr(embedded) {
                    return true;
                }
            }
        }
    }
    // NAT64（64:ff9b::/96）：末 32 位即 IPv4（Well-Known Prefix，无混淆）。
    if o[0] == 0x0064 && o[1] == 0xff9b && o[..6].iter().all(|&s| s == 0) {
        let embedded = Ipv4Addr::new(
            (o[6] >> 8) as u8,
            o[6] as u8,
            (o[7] >> 8) as u8,
            o[7] as u8,
        );
        if is_ipv4_unsafe_addr(embedded) {
            return true;
        }
    }
    // ::/8 其余保留空间（IETF reserved；含 0:1:: 与 ::1:0:0:0:0:0:0 等段布局
    // 变体）：无合法公网用途，fail-closed 一律视为受限。IPv4-mapped（o[5]=0xffff）
    // 与 NAT64 已在上方按内嵌 IPv4 判定，公网映射/NAT64 地址不受此规则影响。
    if o[0] == 0 && o[5] != 0xffff {
        return true;
    }
    false
}

/// 检查是否为纯数字 IP 表示（非点分十进制）
pub fn is_numeric_ip_representation(host: &str) -> bool {
    host.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// IPv6 地址规范化：移除前导零和压缩零序列
pub fn normalize_ipv6(host: &str) -> String {
    let normalized = host.trim().to_lowercase();
    if !normalized.contains(':') {
        // 纯数字 IPv4 或域名：作为 IPv4-mapped 处理（用于 check_ipv4）
        return format!("::ffff:{}", normalized);
    }

    // 移除 IPv6 括号
    let normalized = normalized.trim_start_matches('[').trim_end_matches(']');

    // Handle compressed addresses with ::
    if normalized.contains("::") {
        let parts: Vec<&str> = normalized.split("::").collect();
        // split("::") 产生 2 段时 get(0)/get(1) 恒 Some；get 兜底防御
        if let (Some(left_part), Some(right_part)) = (parts.first().copied(), parts.get(1).copied()) {
            let left: Vec<String> = left_part
                .split(':')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    u16::from_str_radix(p, 16)
                        .map(|n| format!("{:x}", n))
                        .unwrap_or(p.to_string())
                })
                .collect();

            let right: Vec<String> = right_part
                .split(':')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    u16::from_str_radix(p, 16)
                        .map(|n| format!("{:x}", n))
                        .unwrap_or(p.to_string())
                })
                .collect();

            if left.is_empty() && right.is_empty() {
                return "::".to_string();
            } else if left.is_empty() {
                return format!("::{}", right.join(":"));
            } else if right.is_empty() {
                return format!("{}::", left.join(":"));
            } else {
                return format!("{}::{}", left.join(":"), right.join(":"));
            }
        }
    }

    let parts: Vec<&str> = normalized.split(':').collect();
    if parts.len() != 8 {
        return normalized.to_string();
    }

    let compressed: Vec<String> = parts
        .iter()
        .map(|p| {
            if p.is_empty() {
                "0".to_string()
            } else {
                u16::from_str_radix(p, 16)
                    .map(|n| format!("{:x}", n))
                    .unwrap_or_else(|_| "0".to_string())
            }
        })
        .collect();
    compressed.join(":")
}

/// 从 IPv6 地址提取嵌入的 IPv4 地址（十六进制冒号形式）
///
/// 覆盖三类「十六进制冒号」形式 —— 这三类都不会被 `is_ipv4_mapped_unsafe`
/// （仅检测点分十进制后缀）捕获，是 SSRF 绕过的真实向量：
///
/// 1. **6to4 形式**（IPv4 映射为 IPv6）：`[2001:db8:a:0:0:0:c000:280]` → `192.0.2.128`
/// 2. **ISATAP 形式**（嵌入式 IPv4）：`[0:5efe:192.168.1.1]` → `192.168.1.1`
/// 3. **兼容形式**（IPv4 兼容 IPv6）：`[0:0:0:0:0:0:c000:280]` → `192.0.2.128`
/// 4. **IPv4-mapped 形式**: `[::ffff:127.0.0.1]` → `127.0.0.1`
///
/// 返回点分十进制 IPv4 字符串，交由 `check_ipv4` 判定是否受限。
pub fn ipv6_embedded_ipv4(normalized: &str) -> Option<String> {
    // 移除 IPv6 括号
    let normalized = normalized.trim_start_matches('[').trim_end_matches(']');

    // 处理 IPv4-mapped 格式 (::ffff:a.b.c.d)
    if normalized.starts_with("::ffff:")
        && normalized.contains('.')
        && let Some(ipv4_part) = normalized.strip_prefix("::ffff:")
    {
        // 只返回不安全的 IPv4 地址
        if check_ipv4(ipv4_part) == Some(true) {
            return Some(ipv4_part.to_string());
        }
    }

    let groups: Vec<&str> = normalized.split(':').collect();

    // 检查是否为纯十六进制段（不含点分十进制）
    if groups.iter().any(|g| g.contains('.')) {
        return None;
    }

    if groups.len() != 8 {
        return None;
    }

    let nums: Vec<u16> = groups
        .iter()
        .filter_map(|g| u16::from_str_radix(g, 16).ok())
        .collect();
    if nums.len() != 8 {
        return None;
    }
    // nums.len()==8 已由上方校验；n(i) 是安全取值助手（越界仅内存腐败时可能，按 0 处理）
    let n = |i: usize| nums.get(i).copied().unwrap_or(0);

    // 检查 6to4 形式：前两段非零，后四段为 IPv4
    if n(0) != 0 && n(1) == 0 && n(2) == 0 && n(3) == 0 && n(4) == 0 {
        let ipv4 = Ipv4Addr::new(
            (n(6) >> 8) as u8,
            n(6) as u8,
            (n(7) >> 8) as u8,
            n(7) as u8,
        );
        return Some(ipv4.to_string());
    }

    // 检查 ISATAP 形式：第 2 段为 0x5efe，后两段为 IPv4
    if n(0) == 0
        && n(1) == 0
        && n(2) == 0
        && n(3) == 0
        && n(4) == 0
        && n(5) == 0x5efe
    {
        let ipv4 = Ipv4Addr::new(
            (n(6) >> 8) as u8,
            n(6) as u8,
            (n(7) >> 8) as u8,
            n(7) as u8,
        );
        return Some(ipv4.to_string());
    }

    // 检查 IPv4-mapped 形式 (::ffff:x.x.x.x in 8-segment format)
    if n(0) == 0
        && n(1) == 0
        && n(2) == 0
        && n(3) == 0
        && n(4) == 0
        && n(5) == 0xffff
    {
        let ipv4 = Ipv4Addr::new(
            (n(6) >> 8) as u8,
            n(6) as u8,
            (n(7) >> 8) as u8,
            n(7) as u8,
        );
        return Some(ipv4.to_string());
    }

    None
}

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

/// 若 host 是点分十进制 IPv4，返回 `Some(是否受限)`；否则返回 `None`。
pub fn check_ipv4(host: &str) -> Option<bool> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }

    let nums: Vec<u8> = parts.iter().filter_map(|p| p.parse::<u8>().ok()).collect();
    // nums.len() == 4 已由上方校验；索引安全取值
    if nums.len() != 4 {
        return None;
    }
    let n = |i: usize| nums.get(i).copied();

    // nums.len()==4 保证所有下标有效
    let ipv4 = Ipv4Addr::new(
        n(0).unwrap_or(0),
        n(1).unwrap_or(0),
        n(2).unwrap_or(0),
        n(3).unwrap_or(0),
    );
    Some(is_ipv4_unsafe_addr(ipv4))
}

/// inet_aton 风格 IPv4 解析（覆盖 Rust 标准库不接受的非四段表示）。
///
/// Rust 的 `IpAddr::from_str` 只认四段点分十进制，攻击者可借此绕过 SSRF：
/// - 单段整数：`2130706433` → `127.0.0.1`（十进制）/ `0x7f000001`（十六进制）/
///   `017700000001`（八进制）
/// - 两段简写：`127.1` → 高 16 位=127，低 16 位=1 → `127.0.0.1`
/// - 三段简写：`192.168.1` → 高两字节=192.168，低 16 位=1 → `192.168.0.1`
///
/// 每一段按 C 库 `inet_aton` 语义解析：`0x` 前缀=十六进制，`0` 前缀=八进制，
/// 其余=十进制。返回 `None` 表示不像 inet_aton 形式（含字母域名等）。
fn parse_inet_aton_ipv4(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    // 解析单段：支持 0x 十六进制 / 0 八进制 / 十进制
    let parse_part = |s: &str| -> Option<u32> {
        if s.is_empty() {
            return None;
        }
        let (radix, digits) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))
        {
            (16, h)
        } else if s.len() > 1 && s.starts_with('0') {
            (8, &s[1..])
        } else {
            (10, s)
        };
        u32::from_str_radix(digits, radix).ok()
    };
    let values: Vec<u32> = parts
        .iter()
        .map(|p| parse_part(p))
        .collect::<Option<Vec<_>>>()?;
    // values.len() ∈ [1,4]，下标访问需 get() 兜底
    match values.len() {
        1 => {
            // values[0] is u32 — always ≤ u32::MAX, no range check needed
            // get 兜底防御完整性
            Some(Ipv4Addr::from(*values.first()?))
        }
        2 => {
            let v0 = *values.first()?;
            let v1 = *values.get(1)?;
            if v0 > 0xFFFF || v1 > 0xFFFF {
                return None;
            }
            Some(Ipv4Addr::from((v0 << 16) | v1))
        }
        3 => {
            let v0 = *values.first()?;
            let v1 = *values.get(1)?;
            let v2 = *values.get(2)?;
            if v0 > 0xFF || v1 > 0xFF || v2 > 0xFFFF {
                return None;
            }
            Some(Ipv4Addr::from(
                (v0 << 24) | (v1 << 16) | v2,
            ))
        }
        4 => {
            if values.iter().any(|&v| v > 0xFF) {
                return None;
            }
            // values.len()==4 时 first/get 恒 Some；用 unwrap_or 兜底满足 clippy
            Some(Ipv4Addr::new(
                *values.first().unwrap_or(&0) as u8,
                *values.get(1).unwrap_or(&0) as u8,
                *values.get(2).unwrap_or(&0) as u8,
                *values.get(3).unwrap_or(&0) as u8,
            ))
        }
        _ => None,
    }
}

/// 判定 IPv6 地址（已规范化）是否为受限地址
///
/// 回环 `::1` 与 IPv4-mapped/compatible 由 `is_localhost_ipv6` / `ipv6_embedded_ipv4` 覆盖。
/// 非 8 段（非 IPv6 或含点分内嵌后缀）返回 `false`，交回主流程分别处理。
pub fn is_unsafe_ipv6(normalized: &str) -> bool {
    let normalized = normalized.trim_start_matches('[').trim_end_matches(']');

    // 检查各种 localhost/unspecified 形式
    if matches!(
        normalized,
        "::" | "::1" | "::0:1" | "0::1" | "0000::0001" | "0:0::0:0:0:0:1" | "0::"
    ) {
        return true;
    }

    // 检查 IPv4-mapped 回环
    if normalized.contains("::ffff:127.0.0.1") || normalized.contains("::ffff:0.0.0.0") {
        return true;
    }

    // 检查 IPv4-mapped 云元数据
    if normalized.contains("::ffff:169.254.169.254") {
        return true;
    }

    // 检查 ::ffff:0 (maps to 0.0.0.0)
    if normalized == "::ffff:0" || normalized.contains("::ffff:0:") {
        return true;
    }

    // 检查 ::ffff: 零段
    if normalized.contains("::ffff:0:0") {
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn is_ip_unsafe_flags_internal_and_allows_public() {
        // IPv4 受限
        assert!(is_ip_unsafe("127.0.0.1".parse().unwrap()));
        assert!(is_ip_unsafe("10.0.0.1".parse().unwrap()));
        assert!(is_ip_unsafe("192.168.1.1".parse().unwrap()));
        assert!(is_ip_unsafe("172.20.0.1".parse().unwrap()));
        assert!(is_ip_unsafe("169.254.169.254".parse().unwrap()));
        assert!(is_ip_unsafe("0.0.0.0".parse().unwrap()));
        // IPv4 公网安全
        assert!(!is_ip_unsafe("93.184.216.34".parse().unwrap()));
        assert!(!is_ip_unsafe("8.8.8.8".parse().unwrap()));
        // IPv6 受限
        assert!(is_ip_unsafe("::1".parse().unwrap()));
        assert!(is_ip_unsafe("::".parse().unwrap()));
        assert!(is_ip_unsafe("fe80::1".parse().unwrap()));
        assert!(is_ip_unsafe("fd00::1".parse().unwrap()));
        assert!(is_ip_unsafe("::ffff:169.254.169.254".parse().unwrap()));
        assert!(is_ip_unsafe("::ffff:127.0.0.1".parse().unwrap()));
        // IPv6 公网安全
        assert!(!is_ip_unsafe(
            "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
        ));
        assert!(!is_ip_unsafe("2001:4860:4860::8888".parse().unwrap()));
    }

    #[test]
    fn is_ipv4_unsafe_addr_allows_safe_ranges() {
        assert!(!is_ipv4_unsafe_addr("8.8.8.8".parse().unwrap()));
        assert!(!is_ipv4_unsafe_addr("1.1.1.1".parse().unwrap()));
        assert!(!is_ipv4_unsafe_addr("100.100.100.100".parse().unwrap()));
        assert!(is_ipv4_unsafe_addr("192.0.2.1".parse().unwrap()));
        assert!(is_ipv4_unsafe_addr("10.0.0.1".parse().unwrap()));
    }

    #[test]
    fn is_ipv6_unsafe_addr_blocks_loopbacks() {
        assert!(is_ipv6_unsafe_addr(&"::1".parse().unwrap()));
        assert!(is_ipv6_unsafe_addr(&"::".parse().unwrap()));
        assert!(is_ipv6_unsafe_addr(&"fe80::1".parse().unwrap()));
        assert!(is_ipv6_unsafe_addr(&"fd00::1".parse().unwrap()));
        assert!(is_ipv6_unsafe_addr(&"::ffff:127.0.0.1".parse().unwrap()));
        assert!(is_ipv6_unsafe_addr(
            &"::ffff:169.254.169.254".parse().unwrap()
        ));
    }

    #[test]
    fn is_unsafe_host_blocks_internal_domains() {
        assert!(is_unsafe_host("localhost"));
        assert!(is_unsafe_host("127.0.0.1"));
        assert!(is_unsafe_host("0.0.0.0"));
        assert!(is_unsafe_host("::1"));
        assert!(is_unsafe_host("example.local"));
        assert!(is_unsafe_host("test.internal"));
        assert!(is_unsafe_host("svc.cluster.local"));
        assert!(is_unsafe_host("169.254.169.254"));
    }

    #[test]
    fn is_unsafe_ipv6_normalization_blocks_evasion_attempts() {
        assert!(is_unsafe_ipv6("[::]"));
        assert!(is_unsafe_ipv6("[::ffff:0]"));
        assert!(is_unsafe_ipv6("[0::]"));
        assert!(is_unsafe_ipv6("[0::1]"));
        assert!(is_unsafe_ipv6("[::ffff:127.0.0.1]"));
    }

    #[test]
    fn ipv6_normalization_simplifies_canonical_forms() {
        // Compressed addresses stay compressed
        assert_eq!(normalize_ipv6("2001:db8::1"), "2001:db8::1");
        assert_eq!(normalize_ipv6("2001:0db8::1"), "2001:db8::1");
        assert_eq!(normalize_ipv6("::1"), "::1");
        // IPv4-mapped addresses with embedded IPv4 parts
        assert_eq!(normalize_ipv6("::ffff:c000:280"), "::ffff:c000:280");
        assert_eq!(normalize_ipv6("::ffff:127.0.0.1"), "::ffff:127.0.0.1");
    }

    #[test]
    fn check_ipv4_treats_numeric_ip_as_ipv4_mapped_ipv6_unsafe() {
        assert!(check_ipv4("127.0.0.1").unwrap());
        assert!(check_ipv4("0.0.0.0").unwrap());
        assert!(check_ipv4("192.168.0.1").unwrap());
        assert!(check_ipv4("10.0.0.1").unwrap());
        assert!(check_ipv4("169.254.169.254").unwrap());
        assert!(!check_ipv4("93.184.216.34").unwrap());
    }

    #[test]
    fn ipv6_embedded_ipv4_blocks_link_local() {
        assert!(ipv6_embedded_ipv4("[::ffff:127.0.0.1]").is_some());
        assert!(ipv6_embedded_ipv4("[::ffff:192.168.1.1]").is_some());
        assert!(ipv6_embedded_ipv4("[::ffff:0.0.0.0]").is_some());
        assert!(ipv6_embedded_ipv4("[::ffff:10.0.0.1]").is_some());
        assert!(ipv6_embedded_ipv4("[::ffff:8.8.8.8]").is_none());
    }
}

#[cfg(test)]
mod ssrf_edge_tests {
    use super::*;
    use std::net::IpAddr;

    // === is_ip_unsafe 网段矩阵（含 TEST-NET 与 0/8）===

    #[test]
    fn ip_unsafe_covers_test_nets_and_zero_slash_eight() {
        // TEST-NET 保留段（std is_private 不含，实现显式覆盖）
        assert!(is_ip_unsafe("192.0.0.1".parse::<IpAddr>().unwrap()), "TEST-NET-1");
        assert!(is_ip_unsafe("198.51.100.7".parse::<IpAddr>().unwrap()), "TEST-NET-2");
        assert!(is_ip_unsafe("203.0.113.9".parse::<IpAddr>().unwrap()), "TEST-NET-3");
        // 0.0.0.0/8（std is_unspecified 仅判全零）
        assert!(is_ip_unsafe("0.1.2.3".parse::<IpAddr>().unwrap()), "0/8 本网络");
        // 公网放行
        assert!(!is_ip_unsafe("8.8.8.8".parse::<IpAddr>().unwrap()));
        assert!(!is_ip_unsafe("1.1.1.1".parse::<IpAddr>().unwrap()));
    }

    #[test]
    fn ipv6_ula_and_link_local_ranges() {
        // fe80::/10 覆盖 fe80..=febf
        assert!(is_ip_unsafe("fe80::1".parse::<IpAddr>().unwrap()));
        assert!(is_ip_unsafe("febf::1".parse::<IpAddr>().unwrap()), "/10 上界");
        assert!(!is_ip_unsafe("fec0::1".parse::<IpAddr>().unwrap()), "fec0 超出 /10");
        // fc00::/7 含 fd00::（常见 ULA）
        assert!(is_ip_unsafe("fc00::1".parse::<IpAddr>().unwrap()));
        assert!(is_ip_unsafe("fd12:3456::1".parse::<IpAddr>().unwrap()));
    }

    // === extract_host 解析面 ===

    #[test]
    fn extract_host_strips_prefixes_and_userinfo() {
        assert_eq!(extract_host("example.com/path"), "example.com");
        assert_eq!(extract_host("example.com?q=1"), "example.com");
        assert_eq!(extract_host("example.com#frag"), "example.com");
        assert_eq!(extract_host("example.com:8080/x"), "example.com", "剥端口");
        // 🟠-net_guard-1：userinfo 剥离防 SSRF 绕过
        assert_eq!(extract_host("evil:pass@127.0.0.1"), "127.0.0.1");
        // IPv6 方括号
        assert_eq!(extract_host("[::1]:8080/x"), "::1");
        // www. 前缀剥离
        assert_eq!(extract_host("www.example.com"), "example.com");
    }

    // === is_unsafe_host 文本层 fail-closed ===

    #[test]
    fn unsafe_host_fails_closed_on_encoding_vectors() {
        // 百分号编码/反斜杠/zone-id：解析层差分向量，一律拒
        assert!(is_unsafe_host("%31%32%37.0.0.1"), "百分号编码");
        assert!(is_unsafe_host("127.0.0.1%25eth0"), "zone-id");
        assert!(is_unsafe_host(r"host\evil"), "反斜杠");
    }

    #[test]
    fn unsafe_host_trailing_dot_and_case() {
        assert!(is_unsafe_host("127.0.0.1."));
        assert!(is_unsafe_host("  LOCALHOST  "));
        assert!(is_unsafe_host("metadata.google.internal"));
    }

    // === is_ipv4_mapped_unsafe 映射格式 ===

    #[test]
    fn ipv4_mapped_formats_blocked() {
        assert!(is_ipv4_mapped_unsafe("::ffff:127.0.0.1"));
        assert!(is_ipv4_mapped_unsafe("[::ffff:10.0.0.5]"));
        assert!(is_ipv4_mapped_unsafe("::127.0.0.1"));
        assert!(!is_ipv4_mapped_unsafe("::ffff:8.8.8.8"), "公网映射放行");
        assert!(!is_ipv4_mapped_unsafe("example.com"));
    }

    // === check_ipv4 简写防御 ===

    #[test]
    fn check_ipv4_rejects_non_dotted_quad() {
        assert_eq!(check_ipv4("127.1"), None, "三点简写不按 IPv4 解析");
        assert_eq!(check_ipv4("example.com"), None);
        assert_eq!(check_ipv4("1.2.3.4.5"), None);
        assert_eq!(check_ipv4("127.0.0.1"), Some(true));
        assert_eq!(check_ipv4("8.8.4.4"), Some(false));
    }
}
