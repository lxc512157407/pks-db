use super::*;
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
pub(crate) fn parse_inet_aton_ipv4(host: &str) -> Option<Ipv4Addr> {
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

