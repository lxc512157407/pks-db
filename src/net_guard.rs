//! SSRF 防护 — 出站 URL 安全校验
//!
//! 拦截对内网地址、云元数据服务（如 169.254.169.254）、本地回环的出站请求。
//! 在发起任何用户可控的 HTTP/TCP 请求前调用 [`validate_safe_url`]。
//!
//! 修复 A-72 / A-76 / A-84-1：3 处同源 SSRF 漏洞统一收敛至此。

use crate::error::{PksError, PksResult};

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
        return Err(PksError::ValidationError("URL 包含前导或尾部空白字符".into()));
    }

    let url = trimmed_url;

    // 0.6. 检查URL编码绕过（简单的百分号编码检测）
    if url.contains('%') {
        return Err(PksError::ValidationError(format!(
            "URL 包含编码字符（可能的编码绕过）: {}",
            url
        )));
    }

    // 1. scheme 校验（仅支持小写 http:// 和 https://）
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://") {
        r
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
    if is_numeric_ip_representation(&host) {
        return Err(PksError::ValidationError(format!(
            "URL 使用数值 IP 表示法（绕过防护）: {}",
            url
        )));
    }

    // 4. 去掉 IPv6 方括号
    let host = host.trim_start_matches('[').trim_end_matches(']');

    // 4.1. 检查 IPv6 zone ID（%符号）
    if host.contains('%') {
        return Err(PksError::ValidationError(format!(
            "URL 使用 IPv6 zone ID（绕过防护）: {}",
            url
        )));
    }

    // 4.5. 检查 IPv4 映射的 IPv6 地址（如 ::127.0.0.1, ::192.168.1.1）
    if is_ipv4_mapped_unsafe(&host) {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网/回环地址（IPv4 映射 IPv6）: {}",
            url
        )));
    }

    // 5. 规范化 IPv6 地址（压缩形式可能隐藏 localhost）
    let normalized_host = normalize_ipv6(&host);

    if is_unsafe_host(&normalized_host) {
        return Err(PksError::ValidationError(format!(
            "URL 指向受限内网/回环地址: {}",
            url
        )));
    }
    Ok(())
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
                if part.starts_with('0') && part.len() > 1 && part.chars().skip(1).all(|c| c.is_ascii_digit()) {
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

    // 计算冒号数量
    let _colon_count = host.matches(':').count();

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
        result.push_str("0");
    }

    // 添加右边部分
    for (_i, part) in right_parts.iter().enumerate() {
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

    // 检查 IPv4 缩写形式（如 127.1, 127.0.1 等）
    if is_ipv4_shorthand_localhost(&h) {
        return true;
    }

    // 点分十进制 IPv4 私有/保留段
    if let Some(true) = check_ipv4(&h) {
        return true;
    }

    // 内网域名后缀（修复Bug #4: 添加.localdomain）
    if h.ends_with(".internal") || h.ends_with(".local") || h.ends_with(".localhost") || h.ends_with(".localdomain") {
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
    let stripped_host = host.split(':').map(|part| {
        if part.is_empty() {
            String::new()
        } else {
            // 尝试解析为数字以去掉前导零
            part.parse::<u128>().ok().map(|n| n.to_string()).unwrap_or(part.to_string())
        }
    }).collect::<Vec<_>>().join(":");

    if stripped_host == "::1" || stripped_host == "0::1" {
        return true;
    }

    // 规范化后检查
    let normalized = normalize_ipv6(host);

    // 再次去掉规范化结果的前导零
    let normalized_stripped = normalized.split(':').map(|part| {
        if part.is_empty() {
            String::new()
        } else {
            part.parse::<u128>().ok().map(|n| n.to_string()).unwrap_or(part.to_string())
        }
    }).collect::<Vec<_>>().join(":");

    // 检查标准化的 localhost 格式
    let localhost_patterns = vec![
        "0:0:0:0:0:0:0:1",    // 完整形式
        "::1",                 // 压缩形式
        "0:0:0:0:0:0:0:0:1",  // 额外段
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
        host.split("::ffff:").last().or_else(|| host.split("::FFFF:").last())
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
    if parts.len() < 4 && parts.len() > 0 {
        // 检查第一段是否是 127
        if let Some(first) = parts.first() {
            if first.parse::<u8>().ok() == Some(127) {
                return true;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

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
			"http://[::0:1]", "http://[0::1]", "http://[::127.0.0.1]",
			"http://[::ffff:127.0.0.1]", "http://[0:0::0:0:0:0:1]", "http://[0000::0001]",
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
			"http://2130706433", "http://3232235521", "http://2886729728",
			"http://0x7F000001", "http://017700000001", "http://0x7F.0.0.1",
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
			"ftp://127.0.0.1", "file:///etc/passwd", "file://localhost/etc/passwd",
			"gopher://127.0.0.1", "dict://127.0.0.1",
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
			"HTTP://127.0.0.1", "HtTp://127.0.0.1", "hTtP://127.0.0.1",
			"HTTPS://127.0.0.1", "HtTpS://127.0.0.1",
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
			"", " ", "  ", "http://", "http:// ", "http:///", "http://:8080",
		];
		for url in invalid_urls {
			assert!(validate_safe_url(url).is_err(), "无效 URL 应被拒绝: '{}'", url);
		}
	}
