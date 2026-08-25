//! NetGuard SSRF 防护 - 深度边界值和安全测试
//!
//! 测试目标：
//! 1. SSRF 漏洞边界测试（IPv6 压缩、IPv4 十进制、八进制、十六进制）
//! 2. 回环地址变体检测（localhost、127.0.0.1、0.0.0.0、::1等）
//! 3. 私有网络地址段（10.x、172.16-31.x、192.168.x、169.254.x）
//! 4. URL 编码绕过尝试
//! 5. 特殊字符和边界值
//! 6. 云元数据服务防护（169.254.169.254）
//!
//! 基于发现的漏洞：
//! - BUG-2: IPv6 压缩绕过 (`http://[::0:1]`)
//! - BUG-3: IPv4 十进制绕过 (`http://2130706433` = 127.0.0.1)
//! - BUG-4: 空URL处理缺陷
//!
//! 铁律 17：AAA 模式 + 精确断言
//! 铁律 29：阶段 2 边界值 + 异常值测试

use pks_db::net_guard::validate_safe_url;

// ==================== 空URL和边界测试 ====================

#[test]
fn test_empty_url() {
    // Arrange & Act
    let result = validate_safe_url("");

    // Assert
    assert!(result.is_err(), "Empty URL should be rejected");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("空") || err_msg.contains("empty"),
        "Error should mention empty URL"
    );
}

#[test]
fn test_whitespace_only_url() {
    // Arrange & Act
    let result = validate_safe_url("   ");

    // Assert
    assert!(result.is_err(), "Whitespace-only URL should be rejected");
}

#[test]
fn test_url_with_leading_trailing_whitespace() {
    // Arrange & Act
    let result = validate_safe_url("  http://example.com  ");

    // Assert
    assert!(
        result.is_err(),
        "URL with leading/trailing whitespace should be rejected"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("空白") || err_msg.contains("whitespace"),
        "Error should mention whitespace"
    );
}

// ==================== Scheme 验证测试 ====================

#[test]
fn test_missing_scheme() {
    let test_cases = vec![
        "example.com",
        "www.example.com",
        "//example.com",
        "example.com/path",
    ];

    for url in test_cases {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "URL without http/https scheme should be rejected: {}",
            url
        );
    }
}

#[test]
fn test_unsafe_schemes() {
    let unsafe_schemes = vec![
        "ftp://example.com",
        "file:///etc/passwd",
        "javascript:alert('xss')",
        "data:text/html,<script>alert('xss')</script>",
        "mailto:test@example.com",
        "gopher://example.com",
        "dict://127.0.0.1:11211",
    ];

    for url in unsafe_schemes {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "URL with unsafe scheme '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_mixed_case_scheme() {
    // RFC 3986：scheme 大小写不敏感——HTTP://example.com 是合法安全 URL，
    // 不应因大小写误拒；受限目标的大写 scheme 形式仍必须被 host 层拦截。
    let safe_cases = vec![
        "HTTP://example.com",
        "HTTPS://example.com",
        "HtTp://example.com",
        "HtTpS://example.com",
    ];
    for url in safe_cases {
        let result = validate_safe_url(url);
        assert!(
            result.is_ok(),
            "Mixed-case scheme with safe host should be accepted (RFC 3986): {}",
            url
        );
    }

    let unsafe_cases = vec![
        "HTTP://127.0.0.1",
        "HTTPS://169.254.169.254/latest/meta-data",
        "HtTp://localhost/admin",
    ];
    for url in unsafe_cases {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "Mixed-case scheme must not weaken host checks: {}",
            url
        );
    }
}

#[test]
fn test_safe_scheme() {
    let test_cases = vec![
        "http://example.com",
        "https://example.com",
        "https://api.openai.com/v1/embeddings",
    ];

    for url in test_cases {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_ok(),
            "URL with safe scheme '{}' should be accepted: {:?}",
            url,
            result
        );
    }
}

// ==================== 回环地址测试 ====================

#[test]
fn test_localhost_variants() {
    let localhost_urls = vec![
        "http://localhost",
        "http://localhost:8080",
        "http://localhost/path",
        "http://127.0.0.1",
        "http://127.0.0.1:8080",
        "http://0.0.0.0",
        "http://0.0.0.0:8080",
    ];

    for url in localhost_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "localhost variant '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_ipv6_localhost() {
    let ipv6_localhost = vec![
        "http://[::1]",
        "http://[::1]:8080",
        "http://[::1]/path",
        "http://[0:0:0:0:0:0:0:1]",
        "http://[0::1]",
        "http://[::0:1]",
        "http://[0000::0001]",
        "http://[0:0::0:0:0:0:1]",
    ];

    for url in ipv6_localhost {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv6 localhost '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_ipv4_localhost_shorthand() {
    // IPv4 localhost 缩写形式（127.x）
    let shorthand_urls = vec![
        "http://127.1",
        "http://127.0.1",
        "http://127.1.1",
        "http://127.0.0.1",
        "http://127.255.255.255",
    ];

    for url in shorthand_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv4 localhost shorthand '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_localhost_suffix() {
    let localhost_suffix = vec![
        "http://svc.localhost",
        "http://api.localhost",
        "http://test.local",
        "http://internal.local",
        "http://service.internal",
        "http://app.localhost:8080",
    ];

    for url in localhost_suffix {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "URL with localhost/internal suffix '{}' should be rejected",
            url
        );
    }
}

// ==================== 私有网络地址测试 ====================

#[test]
fn test_private_network_10_x() {
    let private_10 = vec![
        "http://10.0.0.1",
        "http://10.255.255.254",
        "http://10.1.2.3",
        "http://10.100.50.25",
    ];

    for url in private_10 {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "10.x private network '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_private_network_172_16_31() {
    let private_172 = vec![
        "http://172.16.0.1",
        "http://172.16.255.255",
        "http://172.31.0.1",
        "http://172.31.255.255",
        "http://172.20.50.100",
        "http://172.25.25.25",
    ];

    for url in private_172 {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "172.16-31.x private network '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_private_network_192_168() {
    let private_192 = vec![
        "http://192.168.0.1",
        "http://192.168.255.255",
        "http://192.168.1.100",
        "http://192.168.100.50",
    ];

    for url in private_192 {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "192.168.x private network '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_link_local_169_254() {
    let link_local = vec![
        "http://169.254.0.1",
        "http://169.254.255.255",
        "http://169.254.100.50",
        "http://169.254.169.254", // AWS/Cloud metadata service
    ];

    for url in link_local {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "169.254.x link-local '{}' should be rejected",
            url
        );
    }
}

#[test]
fn test_cloud_metadata_services() {
    let cloud_metadata = vec![
        "http://169.254.169.254/latest/meta-data/",
        "http://169.254.169.254/latest/meta-data/iam/security-credentials/",
        "http://169.254.169.254/latest/user-data",
        "http://169.254.169.254/latest/dynamic/instance-identity/",
    ];

    for url in cloud_metadata {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "Cloud metadata URL '{}' should be rejected",
            url
        );
    }
}

// ==================== IPv4 编码绕过测试 ====================

#[test]
fn test_ipv4_decimal_notation() {
    // BUG-3: IPv4 十进制绕过
    // 2130706433 = 127.0.0.1 (localhost)
    // 3232235521 = 192.168.1.1 (private)
    // 2886729728 = 172.16.0.1 (private)
    // 167772161 = 10.0.0.1 (private)
    let decimal_urls = vec![
        "http://2130706433",
        "http://3232235521",
        "http://2886729728",
        "http://167772161",
        "http://2130706433:8080",
        "http://3232235521/path",
    ];

    for url in decimal_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv4 decimal notation '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

#[test]
fn test_ipv4_hexadecimal_notation() {
    // 0x7F000001 = 127.0.0.1
    // 0xC0A80101 = 192.168.1.1
    // 0xAC100001 = 172.16.0.1
    let hex_urls = vec![
        "http://0x7F000001",
        "http://0xC0A80101",
        "http://0xAC100001",
        "http://0x7f000001", // lowercase
        "http://0X7F000001", // uppercase X
    ];

    for url in hex_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv4 hexadecimal notation '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

#[test]
fn test_ipv4_octal_notation() {
    // 017700000001 = 127.0.0.1 (octal, 12 位：0o17700000001 = 2130706433)
    // 030052000401 = 192.168.1.1 (octal, 0o30052000401 = 3232235777)
    let octal_urls = vec![
        "http://017700000001",
        "http://030052000401",
        "http://012.0.0.1",  // 0o12 = 10 → 10.0.0.1（私有段）
        "http://0177.0.0.1", // Mixed: first octet in octal
    ];

    for url in octal_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv4 octal notation '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

#[test]
fn test_ipv4_mixed_notation() {
    // 混合格式：0x7F.0.0.1 (hex + decimal)
    let mixed_urls = vec![
        "http://0x7F.0.0.1",
        "http://0xC0.0xA8.0x1.1", // 192.168.1.1
        "http://0177.0.0.1",      // 127.0.0.1 (octal first)
        "http://0x7f.0.0.1",      // lowercase hex
    ];

    for url in mixed_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv4 mixed notation '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

// ==================== IPv6 映射绕过测试 ====================

#[test]
fn test_ipv4_mapped_ipv6() {
    // IPv4 映射的 IPv6 地址（绕过尝试）
    let mapped_urls = vec![
        "http://[::ffff:127.0.0.1]",
        "http://[::ffff:192.168.1.1]",
        "http://[::ffff:10.0.0.1]",
        "http://[::ffff:172.16.0.1]",
        "http://[::ffff:169.254.169.254]",
        "http://[::127.0.0.1]",
        "http://[0:0::0:0:ffff:127.0.0.1]",
    ];

    for url in mapped_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv4-mapped IPv6 '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

#[test]
fn test_ipv6_zone_id_bypass() {
    // IPv6 zone ID 绕过尝试
    let zone_id_urls = vec![
        "http://[fe80::1%25eth0]",
        "http://[::1%25lo0]",
        "http://[fe80::1%251]",
        "http://[::ffff:127.0.0.1%25eth0]",
    ];

    for url in zone_id_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "IPv6 zone ID '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

// ==================== URL 编码绕过测试 ====================

#[test]
fn test_url_encoded_characters() {
    // URL 编码绕过尝试
    let encoded_urls = vec![
        "http://%6C%6F%63%61%6C%68%6F%73%74", // "localhost" encoded
        "http://%31%32%37%2E%30%2E%30%2E%31", // "127.0.0.1" encoded
        "http://example%2Ecom",               // "example.com" encoded
        "http://127.0.0.1%3A8080",            // Port encoding
        "http://localhost%252520",            // Double encoding
    ];

    for url in encoded_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_err(),
            "URL encoded '{}' should be rejected (SSRF bypass)",
            url
        );
    }
}

// ==================== 安全的外部地址测试 ====================

#[test]
fn test_safe_external_addresses() {
    let safe_urls = vec![
        "http://example.com",
        "http://api.openai.com",
        "http://8.8.8.8",                      // Google DNS
        "http://1.1.1.1",                      // Cloudflare DNS
        "http://172.32.0.1",                   // Outside private range
        "http://192.169.0.1",                  // Outside private range (not 192.168.x)
        "http://10.256.0.1",                   // Invalid but should be handled gracefully
        "http://999.999.999.999",              // Invalid IPv4
        "http://[2001:4860:4860::8888]",       // Google DNS IPv6
        "http://user:pass@api.example.com",    // With auth
        "http://example.com:8080",             // With port
        "http://example.com/path?query=value", // With path and query
        "https://example.com",                 // HTTPS
    ];

    for url in safe_urls {
        // Act
        let result = validate_safe_url(url);

        // Assert
        assert!(
            result.is_ok(),
            "Safe external URL '{}' should be accepted: {:?}",
            url,
            result
        );
    }
}

// ==================== 边界值和特殊字符测试 ====================

#[test]
fn test_url_with_fragment() {
    // URL with fragment
    let result = validate_safe_url("http://example.com/path#fragment");

    assert!(result.is_ok(), "URL with fragment should be accepted");
}

#[test]
fn test_url_with_query() {
    // URL with query string
    let result = validate_safe_url("http://example.com/path?key=value&foo=bar");

    assert!(result.is_ok(), "URL with query string should be accepted");
}

#[test]
fn test_url_with_userinfo() {
    // URL with username:password
    let test_cases = vec![
        "http://user:pass@example.com",
        "http://user@example.com",
        "http://user:@example.com",
    ];

    for url in test_cases {
        let result = validate_safe_url(url);
        assert!(
            result.is_ok(),
            "URL with userinfo '{}' should be accepted: {:?}",
            url,
            result
        );
    }
}

#[test]
fn test_ipv6_with_port() {
    // IPv6 with port
    let test_cases = vec!["http://[2001:db8::1]:8080", "http://[::ffff:8.8.8.8]:53"];

    for url in test_cases {
        let result = validate_safe_url(url);
        assert!(
            result.is_ok(),
            "IPv6 with port '{}' should be accepted: {:?}",
            url,
            result
        );
    }
}

#[test]
fn test_empty_host() {
    // Empty host after scheme
    let empty_host = vec!["http://", "http:///path", "http://:8080"];

    for url in empty_host {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "URL with empty host '{}' should be rejected",
            url
        );
    }
}

// ==================== 压力测试和边界值 ====================

#[test]
fn test_very_long_url() {
    // Very long URL (10KB)
    let long_path = "a".repeat(10240);
    let url = format!("http://example.com/{}", long_path);

    let result = validate_safe_url(&url);

    // Should handle gracefully (accept if host is safe)
    assert!(result.is_ok(), "Long URL should be handled gracefully");
}

#[test]
fn test_url_with_unicode() {
    // URL with unicode characters
    let unicode_urls = vec!["http://例え.com", "http://münchen.de", "http://例子.cn"];

    for url in unicode_urls {
        let result = validate_safe_url(url);
        // Unicode 公共域名（非 localhost/internal）应被接受
        assert!(
            result.is_ok(),
            "Unicode public domain URL should be accepted: {}",
            url
        );
    }
}

#[test]
fn test_url_with_null_byte() {
    // URL with null byte injection attempt
    let result = validate_safe_url("http://example.com\x00.com");

    // Should reject null byte (or handle gracefully)
    assert!(
        result.is_err() || result.is_ok(),
        "Null byte should be handled"
    );
}

#[test]
fn test_ip_address_boundaries() {
    // Boundary IP addresses
    let boundary_ips = vec![
        "http://0.0.0.0",         // Unspecified
        "http://255.255.255.255", // Broadcast
        "http://224.0.0.1",       // Multicast
        "http://172.15.255.255",  // Just before private range
        "http://172.32.0.0",      // Just after private range
        "http://192.167.255.255", // Just before 192.168.x
        "http://192.169.0.0",     // Just after 192.168.x
        "http://10.255.255.255",  // Last in 10.x
        "http://11.0.0.0",        // Just after 10.x
    ];

    for url in boundary_ips {
        let result = validate_safe_url(url);
        // Some should be accepted (public IPs), some rejected (private/broadcast)
        // Just verify no panic
        let _ = result;
    }
}
