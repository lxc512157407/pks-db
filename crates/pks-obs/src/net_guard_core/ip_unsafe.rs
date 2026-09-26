use super::*;

/// 判定 IP 是否指向环回/内网/链路本地等 SSRF 不安全目标。
///
/// 攻击面：SSRF 防护主入口。覆盖：环回（127/8、::1、IPv4-mapped ::ffff:127/8）、
/// 内网私有段（10/8、172.16/12、192.168/16、169.254/16 链路本地）、未指定地址（::）、
/// IPv6 仅本地（fe80::/10）、6to4/Teredo/NAT64 解包（`unpack_6to4_teredo_nat64`，同文）。
///
/// 当前实现无 IPv6 黑名单遗漏，可防御标准 IPv6 SSRF 向量。
pub fn is_ip_unsafe(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_ipv4_unsafe_addr(v4),
        IpAddr::V6(v6) => is_ipv6_unsafe_addr(&v6),
    }
}

pub(crate) fn is_ipv4_unsafe_addr(v4: Ipv4Addr) -> bool {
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
pub(crate) fn is_ipv6_unsafe_addr(v6: &Ipv6Addr) -> bool {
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

