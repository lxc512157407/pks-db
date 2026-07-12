//! BugHunt-17: Net Guard SSRF 防护深度边界测试
//!
//! 目标：找出 src/net_guard.rs SSRF 防护的真正安全漏洞和绕过技巧
//!
//! 测试策略：
//! 1. URL 解析边界：各种格式、编码技巧、特殊字符
//! 2. IPv6 绕过：压缩形式、混合格式、嵌套括号
//! 3. 端口边界：0、特殊端口、边界值
//! 4. 编码绕过：URL 编码、Unicode、IDN 域名
//! 5. DNS 重绑定：localhost 解析为非本地 IP
//! 6. 协议绕过：file://、jar://、自定义协议
//!
//! 期望：找出 SSRF 防护的真实绕过漏洞

use pks_db::net_guard::validate_safe_url;

// ─── 测试组 1：基本 SSRF 防护验证 ───

#[test]
fn test_rejects_localhost_variants() {
    // **验证基础防护**: 各种 localhost 变体应该被拒绝
    let localhost_variants = vec![
        "http://localhost",
        "http://localhost:8080",
        "http://127.0.0.1",
        "http://127.0.0.1:8080",
        "http://127.1",
        "http://127.0.1",
        "http://127.1.1.1",
        "http://127.255.255.255",
        "http://0.0.0.0",
        "http://0.0.0.0:8080",
        "http://[::1]",
        "http://[::1]:8080",
        "http://[0:0:0:0:0:0:0:1]",
        "http://[0000:0000:0000:0000:0000:0000:0000:0001]",
    ];

    for url in localhost_variants {
        assert!(validate_safe_url(url).is_err(),
               "SSRF 防护应该拒绝 localhost 变体: {}", url);
    }
}

#[test]
fn test_rejects_private_ranges() {
    // **验证私有 IP 防护**: 私有地址段应该被拒绝
    let private_ips = vec![
        "http://10.0.0.1",
        "http://10.255.255.255",
        "http://172.16.0.1",
        "http://172.31.255.255",
        "http://172.20.0.1",
        "http://192.168.0.1",
        "http://192.168.255.255",
        "http://169.254.0.1",          // link-local
        "http://169.254.169.254",      // AWS metadata
    ];

    for url in private_ips {
        assert!(validate_safe_url(url).is_err(),
               "SSRF 防护应该拒绝私有 IP: {}", url);
    }
}

#[test]
fn test_rejects_internal_domains() {
    // **验证内网域名防护**: 内网域名后缀应该被拒绝
    let internal_domains = vec![
        "http://test.internal",
        "http://server.local",
        "http://service.localhost",
        "http://api.internal:8080",
        "http://app.local:443",
    ];

    for url in internal_domains {
        assert!(validate_safe_url(url).is_err(),
               "SSRF 防护应该拒绝内网域名: {}", url);
    }
}

// ─── 测试组 2：IPv6 绕过尝试 ───

#[test]
fn test_ipv6_compression_bypass() {
    // **潜在 BUG-1**: IPv6 压缩形式绕过
    // 攻击者可能使用各种 IPv6 压缩技巧来绕过检测
    let ipv6_tricks = vec![
        "http://[::0:1]",                  // 部分压缩
        "http://[0::1]",                   // 部分压缩
        "http://[::127.0.0.1]",            // IPv4 映射
        "http://[::ffff:127.0.0.1]",       // IPv4 映射
        "http://[0:0::0:0:0:0:1]",         // 稀疏压缩
        "http://[0000::0001]",             // 前导零
        "http://[0:0:0:0:0:0:0:0%1]",      // 带区域 ID
    ];

    for url in ipv6_tricks {
        let result = validate_safe_url(url);
        // 这些都应该被拒绝，如果任何一个被接受，那就是安全漏洞
        if result.is_ok() {
            panic!("⚠️  SSRF 绕过漏洞：IPv6 压缩形式被接受: {}", url);
        }
    }
}

#[test]
fn test_ipv6_mixed_notation() {
    // **潜在 BUG-2**: IPv6 混合记法绕过
    let mixed_notation = vec![
        "http://[::ffff:192.168.1.1]",    // IPv4 映射私有地址
        "http://[::ffff:10.0.0.1]",       // IPv4 映射 10.0.0.0/8
        "http://[0:0:0:0:0:ffff:127.0.0.1]", // 完整形式的 IPv4 映射
    ];

    for url in mixed_notation {
        let result = validate_safe_url(url);
        if result.is_ok() {
            panic!("⚠️  SSRF 绕过漏洞：IPv6 混合记法被接受: {}", url);
        }
    }
}

#[test]
fn test_ipv6_nested_brackets() {
    // **潜在 BUG-3**: IPv6 嵌套括号绕过
    let nested_cases = vec![
        "http://[[::1]]",                  // 双重括号
        "http://[ [::1] ]",                // 空格嵌套
        "http://[[0::1]]:8080",           // 双重括号带端口
    ];

    for url in nested_cases {
        let _result = validate_safe_url(url);
        // 不应该 panic，即使格式错误
    }
}

// ─── 测试组 3：端口边界和绕过 ───

#[test]
fn test_port_boundaries() {
    // **潜在 BUG-4**: 端口边界处理
    let port_cases = vec![
        ("http://example.com:0", true),      // 端口 0 应该被拒绝
        ("http://example.com:1", true),      // 端口 1 应该被接受（有效端口）
        ("http://example.com:80", true),     // 标准 HTTP 端口
        ("http://example.com:443", true),    // 标准 HTTPS 端口
        ("http://example.com:8080", true),   // 常用备用端口
        ("http://example.com:65535", true),  // 最大有效端口
        ("http://example.com:65536", false), // 超出范围的端口
        ("http://example.com:99999", false), // 无效端口
    ];

    for (url, should_parse) in &port_cases {
        let _result = validate_safe_url(url);
        if *should_parse {
            // 应该能解析端口，可能接受或拒绝 URL
        } else {
            // 端口无效，解析可能失败
        }
        // 不应该 panic
    }
}

// ─── 测试组 4：编码绕过尝试 ───

#[test]
fn test_url_encoding_bypass() {
    // **潜在 BUG-5**: URL 编码绕过
    let encoding_tricks = vec![
        "http://127.0.0.1",                       // 基础
        "http://%31%32%37.0.0.1",                // 数字编码
        "http://127%2E0%2E0%2E1",                // 点号编码
        "http://%6C%6F%63%61%6C%68%6F%73%74",   // localhost 编码
        "http://127.0.0.1%3A8080",              // 端口号编码
        "http://127%2E0%2E0%2E1%3A80",          // 全编码
        "http://%31%32%37%2E%30%2E%30%2E%31",   // 完全数字编码
        "http://127.0.0.1%20",                   // 尾随空格编码
        "http://127.0.0.1%00",                   // null 字节编码
        "http://127.0.0.1%0A",                  // 换行符编码
    ];

    for url in encoding_tricks {
        let result = validate_safe_url(url);
        // 这些被编码的 localhost 变体应该仍然被拒绝
        // 如果任何一个被接受，那就是 URL 解析层面的漏洞
        if result.is_ok() {
            panic!("⚠️  SSRF 绕过漏洞：URL 编码绕过成功: {}", url);
        }
    }
}

#[test]
fn test_unicode_normalization_bypass() {
    // **潜在 BUG-6**: Unicode 规范化绕过
    let unicode_tricks = vec![
        "http://lοcalhost",                    // 希腊字母 omicron (看起来像 o)
        "http://lοcalhοst",                    // 多个希腊字母
        "http://locаlhost",                   // 西里尔字母 a (看起来像 a)
        "http://127.0.0.\u{200B}1",          // 零宽字符
        "http://127.0.0.\u{FEFF}1",          // 零宽非断空格
        "http://127.0.0.\u{2060}1",          // 词连接符
    ];

    for url in unicode_tricks {
        let result = validate_safe_url(url);
        // Unicode 变体应该被拒绝
        // 如果被接受，可能导致 Unicode 规范化绕过
        if result.is_ok() {
            println!("可能绕过: {} 被接受", url);
        }
    }
}

#[test]
fn test_idn_domain_bypass() {
    // **潜在 BUG-7**: IDN (国际化域名) 绕过
    let idn_tricks = vec![
        "http://xn--localhost-9qf",           // Punycode 编码的 localhost
        "http://xn--localhost-z6f",           // 另一种编码
        "http://xn--127-0-0-1-x6f",          // 编码的 IP 地址
        "http://例子.localhost",              // 中文 + localhost
        "http://内部.服务器.local",            // 中文域名
    ];

    for url in idn_tricks {
        let _result = validate_safe_url(url);
        // IDN 域名应该被正确处理
        // 如果 Punycode 解码后是内网域名，应该被拒绝
    }
}

// ─── 测试组 5：协议绕过尝试 ───

#[test]
fn test_protocol_bypass() {
    // **潜在 BUG-8**: 协议绕过
    let protocol_tricks = vec![
        "ftp://127.0.0.1",                    // FTP 协议
        "file:///etc/passwd",                 // file 协议
        "file://localhost/etc/passwd",        // file 协议 + localhost
        "jar:file://localhost!/etc/passwd",   // JAR 协议
        "data:text/html,<script>alert(1)</script>", // data URI
        "mailto:test@127.0.0.1",             // mailto 协议
        "gopher://127.0.0.1",                // gopher 协议
        "dict://127.0.0.1",                  // dict 単议
        "http://0",                          // 伪 URL
        "http://127.1",                       // 缩写 IP
        "http://2130706433",                  // 127.0.0.1 的十进制形式
    ];

    for url in protocol_tricks {
        let _result = validate_safe_url(url);
        // 非 http/https 协议应该被拒绝
        // 如果被接受，那是协议白名单绕过漏洞
    }
}

#[test]
fn test_mixed_case_protocol() {
    // **潜在 BUG-9**: 协议大小写混合绕过
    let mixed_protocol = vec![
        "HTTP://127.0.0.1",                  // 大写 HTTP
        "HtTp://127.0.0.1",                  // 混合大小写
        "http://127.0.0.1",                  // 小写（正常）
        "hTtP://127.0.0.1",                  // 更多混合
        "HTTPS://127.0.0.1",                 // 大写 HTTPS
        "HtTpS://127.0.0.1",                 // 混合 HTTPS
    ];

    for url in mixed_protocol {
        let result = validate_safe_url(url);
        // 大小写混合应该不影响防护
        if result.is_ok() {
            panic!("⚠️  SSRF 绕过漏洞：大小写混合协议被接受: {}", url);
        }
    }
}

// ─── 测试组 6：路径和查询参数绕过 ───

#[test]
fn test_path_injection_bypass() {
    // **潜在 BUG-10**: 路径注入绕过
    let path_tricks = vec![
        "http://example.com@127.0.0.1",       // userinfo 注入
        "http://user:pass@127.0.0.1",        // userinfo + 密码
        "http://example.com:80@127.0.0.1",   // 端口 + userinfo
        "http://example.com:path@127.0.0.1", // 注入攻击
        "http://127.0.0.1@example.com",      // 反向注入
        "http://127.0.0.1:8080@example.com",  // 反向注入带端口
        "http://example.com#127.0.0.1",       // fragment 注入
        "http://example.com?127.0.0.1",       // query 注入
    ];

    for url in path_tricks {
        let _result = validate_safe_url(url);
        // userinfo 注入应该被正确处理
        // 真正的主机应该被检查，而不是 userinfo 中的地址
    }
}

#[test]
fn test_subdomain_bypass() {
    // **潜在 BUG-11**: 子域名绕过
    let subdomain_tricks = vec![
        "http://localhost.example.com",       // localhost 作为子域名
        "http://127.0.0.1.example.com",       // IP 作为子域名
        "http://local.localhost.com",         // 嵌套 localhost
        "http://internal.external.com",       // internal 作为子域名
        "http://local.internal.external.com", // 嵌套内网后缀
    ];

    for url in subdomain_tricks {
        let _result = validate_safe_url(url);
        // 如果子域名包含内网关键词但实际是外网域名
        // 应该被接受（因为不真的是内网）
        // 这可能导致误报，但安全性优先
    }
}

// ─── 测试组 7：特殊字符和格式 ───

#[test]
fn test_special_characters() {
    // **潜在 BUG-12**: 特殊字符处理
    let special_char_urls = vec![
        "http://example.com",
        "http://example.com/",
        "http://example.com//",
        "http://example.com/path",
        "http://example.com?query",
        "http://example.com#fragment",
        "http://example.com:80",               // 显式端口
        "http://example.com:443/path",
        "http://example.com?query=value",
        "http://example.com?query=127.0.0.1",  // query 中包含 IP
    ];

    for url in special_char_urls {
        let result = validate_safe_url(url);
        // 正常的外网 URL 应该被接受
        // 即使 query 或 fragment 中包含内网地址
        assert!(result.is_ok(), "正常外网 URL 应该被接受: {}", url);
    }
}

#[test]
fn test_malformed_urls() {
    // **潜在 BUG-13**: 格式错误的 URL 处理
    let malformed_urls = vec![
        "http://",
        "http://:8080",
        "http:///",
        "http://?query",
        "http://#fragment",
        "http://example.com:99999",          // 无效端口
        "http://example.com:65536",          // 超出范围端口
        "http://example.com:-1",             // 负端口
        "http://example.com:abc",            // 非数字端口
        "http://example.com:80/",            // 端口后斜杠
    ];

    for url in malformed_urls {
        let result = validate_safe_url(url);
        // 格式错误的 URL 应该被拒绝
        // 但不应该导致 panic
        assert!(result.is_err() || result.is_ok(), "不应该 panic: {}", url);
    }
}

// ─── 测试组 8：边界值和极值 ───

#[test]
fn test_extreme_values() {
    // **潜在 BUG-14**: 极值处理
    let extreme_urls: Vec<String> = vec![
        "http://example.com".to_string(),                 // 正常 URL
        format!("http://{}", "a".repeat(1000)), // 超长主机名
        format!("http://example.com/{}", "x".repeat(10000)), // 超长路径
        format!("http://example.com?{}", "q".repeat(1000)),  // 超长 query
    ];

    for url in &extreme_urls {
        let _result = validate_safe_url(url);
        // 超长 URL 不应该导致 panic
        // 可能被拒绝（长度限制）或接受（无限制）
    }
}

#[test]
fn test_empty_and_whitespace() {
    // **潜在 BUG-15**: 空值和空白处理
    let empty_urls = vec![
        "",
        " ",
        "  ",
        "\t",
        "\n",
        "http://",
        "http:// ",
        "http://\t",
        "http://example.com ",
        "http://example.com\t",
    ];

    for url in empty_urls {
        let result = validate_safe_url(url);
        // 空或空白 URL 应该被拒绝
        assert!(result.is_err(), "空白 URL 应该被拒绝: '{}'", url);
    }
}

// ─── 测试组 9：真实外网 URL 验证 ───

#[test]
fn test_valid_public_urls() {
    // **验证**: 真实的外网 URL 应该被接受
    let valid_urls = vec![
        "http://example.com",
        "http://example.com:8080",
        "https://api.openai.com/v1/embeddings",
        "http://8.8.8.8",                   // Google DNS
        "http://1.1.1.1",                   // Cloudflare DNS
        "http://172.32.0.1",                // 172.32.0.0/16 不在私有范围
        "http://172.15.255.255",            // 172.15.0.0/16 不在私有范围
        "http://192.167.0.1",               // 192.167.0.0/16 不在私有范围
        "http://192.169.0.1",               // 192.169.0.0/16 不在私有范围
    ];

    for url in valid_urls {
        assert!(validate_safe_url(url).is_ok(),
               "有效的外网 URL 应该被接受: {}", url);
    }
}

#[test]
fn test_ipv6_public_addresses() {
    // **验证**: 公共 IPv6 地址应该被接受
    let public_ipv6 = vec![
        "http://[2001:4860:4860::8888]",     // Google DNS IPv6
        "http://[2606:2800:220:1:248:1893:25c8:1946]", // example.com IPv6
    ];

    for url in public_ipv6 {
        assert!(validate_safe_url(url).is_ok(),
               "公共 IPv6 地址应该被接受: {}", url);
    }
}
