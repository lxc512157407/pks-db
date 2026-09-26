use super::*;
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

