use super::*;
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

