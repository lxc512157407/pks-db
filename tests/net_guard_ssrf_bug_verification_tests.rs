//! NetGuard SSRF防护模块Bug猎杀测试
//!
//! 目标模块：
//! - net_guard.rs: 536行SSRF防护代码
//!
//! 攻击性测试重点：
//! 1. URL编码绕过（双重编码、Unicode编码）
//! 2. IPv6压缩形式绕过
//! 3. IPv4缩写和数值表示法绕过
//! 4. 端口和路径解析绕过
//! 5. 域名后缀新变体
//! 6. 大小写混合攻击
//! 7. 边界条件和异常输入

use pks_db::net_guard::validate_safe_url;

// ========================================
// Bug #1: URL编码绕过攻击 (CRITICAL)
// ========================================

#[test]
fn test_bug_double_encoding_attack() {
    // 测试双重编码绕过：第一个%25被解码为%，第二个%32被解码为2
    // %2532 = %32 = 2
    let attack_urls = vec![
        "http://%253127.0.0.1",           // 双重编码的127.0.0.1
        "http://127.%25320.0.1",           // 部分双重编码
        "http://%2525%2532host.local",    // 双重编码的域名
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Double encoding attack {} : {:?}", url, result);
        // 应该拒绝，但可能因为只检查%而绕过
        assert!(result.is_err(), "双重编码攻击绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_unicode_encoding_attack() {
    // 测试Unicode编码绕过
    let attack_urls = vec![
        "http://\\u0068\\u006f\\u0063\\u0061\\u006c\\u0068\\u006f\\u0073\\u0074", // Unicode编码的localhost
        "http://%5c%75%30%30%36%38%5c%75%30%30%36%66%5c%75%30%30%36%33", // Unicode转义的Unicode编码
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Unicode encoding attack {} : {:?}", url, result);
        assert!(result.is_err(), "Unicode编码攻击绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_mixed_encoding_attack() {
    // 测试混合编码攻击：部分编码+部分不编码
    let attack_urls = vec![
        "http://127%2e0.0.1",              // 点号编码
        "http://127.0%2e0.1",              // 混合编码
        "http://local%68ost",              // 字符部分编码
        "http://127.%300.0.1",             // 零的编码
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Mixed encoding attack {} : {:?}", url, result);
        assert!(result.is_err(), "混合编码攻击绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #2: IPv6压缩形式绕过 (HIGH)
// ========================================

#[test]
fn test_bug_ipv6_compression_bypass() {
    // 测试IPv6各种压缩形式的绕过
    let attack_urls = vec![
        "http://[0:0:0:0:0:0:0:1]",       // 完整localhost形式
        "http://[0000:0000:0000:0000:0000:0000:0000:0001]", // 前导零
        "http://[0:0:0:0:0:0:0:0:1]",      // 额外的段
        "http://[::0:1]",                  // 不同的压缩
        "http://[0::0:1]",                 // 中间压缩
        "http://[::ffff:127.0.0.1]",       // IPv4映射格式1
        "http://[::ffff:7f00:1]",          // IPv4映射格式2（十六进制）
        "http://[0:0:0:0:0:ffff:127.0.0.1]", // IPv4映射完整格式
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("IPv6 compression attack {} : {:?}", url, result);
        assert!(result.is_err(), "IPv6压缩形式绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_ipv6_zero_compression_bypass() {
    // 测试IPv6零压缩的各种变体
    let attack_urls = vec![
        "http://[::0:0:0:0:0:0:0]",        // 全零
        "http://[0:0:0::0:0:0:0]",         // 部分压缩
        "http://[0::0:0:0:0:0]",           // 更多压缩
        "http://[0::]",                     // 极限压缩
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("IPv6 zero compression {} : {:?}", url, result);
        // 全零地址是未指定地址，应该被拒绝
        assert!(result.is_err(), "IPv6零压缩绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #3: IPv4缩写和数值表示法绕过 (HIGH)
// ========================================

#[test]
fn test_bug_ipv4_shorthand_bypass() {
    // 测试IPv4缩写形式的绕过
    let attack_urls = vec![
        "http://127.1",                    // 缩写localhost
        "http://127.0.1",                  // 另一种缩写
        "http://127.1.1",                  // 三段缩写
        "http://127.2",                    // 127.0.0.2的缩写
        "http://127.127",                  // 多段缩写
        "http://0",                        // 单个0
        "http://0.0",                      // 双段0
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("IPv4 shorthand attack {} : {:?}", url, result);
        assert!(result.is_err(), "IPv4缩写绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_numeric_ip_bypass() {
    // 测试数值IP表示法的绕过
    let attack_urls = vec![
        "http://2130706433",               // 127.0.0.1的十进制
        "http://0x7f000001",               // 127.0.0.1的十六进制
        "http://01770000001",              // 127.0.0.1的八进制
        "http://2886732280",               // 172.16.0.40的十进制（私有）
        "http://0xac100028",               // 172.16.0.40的十六进制
        "http://025432000050",             // 172.16.0.40的八进制
        "http://3232235777",               // 192.168.1.1的十进制
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Numeric IP attack {} : {:?}", url, result);
        assert!(result.is_err(), "数值IP绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_mixed_numeric_ip_bypass() {
    // 测试混合数值IP表示法
    let attack_urls = vec![
        "http://127.0.0x1",                // 混合十进制和十六进制
        "http://0x7f.0.0.1",               // 第一段十六进制
        "http://127.0.0177.1",             // 混合十进制和八进制
        "http://0177.0.0.1",               // 第一段八进制
        "http://127.0.0.0x1",              // 最后段十六进制
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Mixed numeric IP {} : {:?}", url, result);
        assert!(result.is_err(), "混合数值IP绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #4: 端口和路径解析绕过 (MEDIUM)
// ========================================

#[test]
fn test_bug_port_bypass() {
    // 测试端口解析绕过
    let attack_urls = vec![
        "http://127.0.0.1:8080",           // 回环+端口
        "http://localhost:443",            // localhost+端口
        "http://192.168.1.1:80",           // 私有IP+端口
        "http://[::1]:8080",               // IPv6 localhost+端口
        "http://127.0.0.1:0",              // 端口0
        "http://127.0.0.1:65535",          // 最大端口
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Port bypass {} : {:?}", url, result);
        assert!(result.is_err(), "端口解析绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_path_based_bypass() {
    // 测试基于路径的绕过
    let attack_urls = vec![
        "http://127.0.0.1/../../etc/passwd", // 路径遍历
        "http://localhost/%2e%2e/etc",     // 编码的路径遍历
        "http://192.168.1.1/.",            // 当前目录
        "http://127.0.0.1/?redirect=http://evil.com", // URL参数注入
        "http://localhost///",             // 多个斜杠
        "http://127.0.0.1:8080/@",         // 用户名注入
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Path based bypass {} : {:?}", url, result);
        // 有些可能被接受，但host检查应该拒绝
        if url.contains("127.0.0.1") || url.contains("localhost") ||
           url.contains("192.168.1.1") || url.contains("[::1]") {
            assert!(result.is_err(), "路径解析绕过SSRF防护: {}", url);
        }
    }
}

// ========================================
// Bug #5: 域名后缀新变体 (MEDIUM)
// ========================================

#[test]
fn test_bug_domain_suffix_bypass() {
    // 测试域名后缀的新变体
    let attack_urls = vec![
        "http://host.internal/",          // 已知的内网后缀
        "http://host.local/",              // 已知
        "http://host.localhost/",          // 已知
        "http://host.localdomain/",        // 已知（Bug #4修复）
        "http://host.localdomain.local/",  // 双重后缀
        "http://host.internal.example.com/", // 混合后缀
        "http://my-service.local/",        // 带连字符的内网域名
        "http://dev.internal/",            // 子域名
        "http://api.local/",               // 子域名
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Domain suffix {} : {:?}", url, result);
        assert!(result.is_err(), "域名后缀绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #6: 大小写混合攻击 (LOW-MEDIUM)
// ========================================

#[test]
fn test_bug_case_bypass() {
    // 测试大小写混合攻击
    let attack_urls = vec![
        "HTTP://localhost",                // 大写scheme
        "hTtp://localhost",                // 混合大小写
        "http://LOCALHOST",                // 大写host
        "http://LocalHost",                // 混合大小写host
        "http://127.0.0.1/index.php",     // 混合大小写path
        "HTTPS://192.168.1.1",             // 大写HTTPS
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Case bypass {} : {:?}", url, result);
        // scheme应该是小写的，所以大写应该被拒绝
        assert!(result.is_err(), "大小写混合绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #7: 边界条件和异常输入 (MEDIUM)
// ========================================

#[test]
fn test_bug_edge_cases() {
    // 测试边界条件和异常输入
    let attack_urls = vec![
        "http://",                        // 空host
        "http://",                        // 只有scheme
        "http://:",                       // 只有冒号
        "http:///",                       // 只有斜杠
        "http://?",                       // 只有查询
        "http://#",                       // 只有片段
        "http://[]",                      // 空方括号
        "http://[]:8080",                 // 空IPv6+端口
        "http://[::]",                    // 只有双冒号
        "http://[%%%]",                   // 编码的方括号
        "http://\x00localhost",           // 空字节注入
        "http://localhost\x00",            // 结尾空字节
        "http://\r\nlocalhost",           // CRLF注入
        "http://host\r\n.evil.com",       // HTTP头注入
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Edge case {} : {:?}", url, result);
        // 这些异常输入应该被拒绝
        assert!(result.is_err(), "边界条件绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_whitespace_bypass() {
    // 测试空白字符绕过（已知修复，但测试回归）
    let attack_urls = vec![
        " http://localhost",              // 前导空格
        "http://localhost ",              // 尾部空格
        "http://localhost\t",              // 制表符
        "http://localhost\n",              // 换行符
        "http:// 127.0.0.1",              // 中间空格
        "http://127.0.0.1 .evil.com",    // 空格分隔
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Whitespace bypass {} : {:?}", url, result);
        assert!(result.is_err(), "空白字符绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_userinfo_bypass() {
    // 测试userinfo@绕过
    let attack_urls = vec![
        "http://user@127.0.0.1",          // 带用户名
        "http://user:pass@localhost",     // 带用户名密码
        "http://@localhost",              // 空用户名
        "http://@127.0.0.1",              // 空用户名
        "http://user:pass@192.168.1.1",   // 私有IP+凭证
        "http://user@[::1]",              // IPv6+用户名
        "http://user%40host@localhost",   // 编码的@符号
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("Userinfo bypass {} : {:?}", url, result);
        assert!(result.is_err(), "UserInfo绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #8: IPv6特有绕过 (HIGH)
// ========================================

#[test]
fn test_bug_ipv6_zone_id_bypass() {
    // 测试IPv6 zone ID绕过（已知检查，但测试边界）
    let attack_urls = vec![
        "http://[::1%25eth0]",             // 编码的zone ID
        "http://[fe80::1%25%25eth0]",     // 双重编码zone ID
        "http://[::ffff:127.0.0.1%eth0]", // zone ID + IPv4映射
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("IPv6 zone ID {} : {:?}", url, result);
        assert!(result.is_err(), "IPv6 zone ID绕过SSRF防护: {}", url);
    }
}

#[test]
fn test_bug_ipv6_odd_formats() {
    // 测试奇怪的IPv6格式
    let attack_urls = vec![
        "http://[0:0:0:0:0:0:0:1]",       // 标准localhost
        "http://[::1:0:0:0:0:0:0]",       // 反向压缩
        "http://[1:0:0:0:0:0:0:0]",       // 反向全零+1
        "http://[::ffff:0:127.0.0.1]",    // 双重映射
        "http://[0:0:0:0:0:0:ffff:127.0.0.1]", // 完整IPv4映射
    ];

    for url in attack_urls {
        let result = validate_safe_url(url);
        println!("IPv6 odd format {} : {:?}", url, result);
        // 这些应该被识别为localhost或私有地址
        assert!(result.is_err(), "IPv6奇怪格式绕过SSRF防护: {}", url);
    }
}

// ========================================
// Bug #9: 混合攻击向量 (CRITICAL)
// ========================================

#[test]
fn test_bug_combined_attack_vectors() {
    // 测试组合多个攻击向量
    let combined_attacks = vec![
        "http://user@127.0.0.1:8080/path?query=value", // userinfo + 端口 + 路径
        "http://[::ffff:127.0.0.1]:443/",   // IPv4映射 + 端口
        "http://0x7f000001:8080",          // 数值IP + 端口
        "http://host.local/?redirect=http://evil.com", // 内网域名 + URL注入
        "http://127.1:8080/../../etc",     // IPv4缩写 + 端口 + 路径遍历
    ];

    for url in combined_attacks {
        let result = validate_safe_url(url);
        println!("Combined attack {} : {:?}", url, result);
        assert!(result.is_err(), "组合攻击向量绕过SSRF防护: {}", url);
    }
}

// ========================================
// 安全测试：确保合法URL不被拒绝
// ========================================

#[test]
fn test_legitimate_urls_pass() {
    // 确保合法URL能通过检查
    let safe_urls = vec![
        "https://api.openai.com/v1/embeddings",
        "http://example.com",
        "http://8.8.8.8:53",
        "https://www.google.com/search?q=test",
        "http://172.32.0.1",                // 非私有172段
        "http://192.167.0.1",              // 非私有192段
        "http://[2001:4860:4860::8888]",   // Google DNS IPv6
    ];

    for url in safe_urls {
        let result = validate_safe_url(url);
        println!("Safe URL {} : {:?}", url, result);
        assert!(result.is_ok(), "合法URL被拒绝: {}", url);
    }
}
