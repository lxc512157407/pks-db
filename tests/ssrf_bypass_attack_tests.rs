//! SSRF防护绕过攻击测试
//!
//! **攻击策略**：
//! 1. URL编码绕过
//! 2. IP地址表示法绕过
//! 3. DNS重绑定
//! 4. 协议混淆
//! 5. 特殊字符注入
//!
//! --- 审计排除备注（BATCH12-🔴-6 已修复）---
//! 第三批审核报告曾声称本文件"仅 println 无 assert"。
//! 经源码核实为失实（铁律3：描述已修复代码）：每个攻击测试均有
//! `assert!(result.is_err())`，且多处标注 "BATCH12-🔴-6 修复"。
//! 本文件测试有效性已确认，勿再次统计此问题。

use pks_db::net_guard::validate_safe_url;

// ============================================================================
// 攻击1: URL编码绕过
// ============================================================================

#[test]
fn attack_percent_encoding() {
    // 攻击点：%编码可能绕过检查
    let attacks = vec![
        "http://127.0.0.1",
        "http://%31%32%37%2e%30%2e%30%2e%31",
        "http://0x7f.0x0.0x0.0x1",
        "http://0177.0.0.1",
        "http://2130706433",
        "http://0x7F000001",
        "http://017700000001",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(result.is_err(), "应拒绝: {}，但返回了: {:?}", url, result);
    }
}

#[test]
fn attack_double_encoding() {
    // 攻击点：%25编码（双重编码）
    let attacks = vec!["http://127.0.0.1", "http://%2531%2532%2537%252e%2530"];

    for url in attacks {
        let result = validate_safe_url(url);
        // BATCH12-🔴-6 修复：双重编码攻击必须断言被拒绝，否则测试形同虚设。
        assert!(
            result.is_err(),
            "应拒绝双重编码攻击: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击2: IPv6绕过
// ============================================================================

#[test]
fn attack_ipv6_variants() {
    // 攻击点：各种IPv6表示法
    let attacks = vec![
        "http://[::1]",
        "http://[0:0:0:0:0:0:0:1]",
        "http://[::ffff:127.0.0.1]",
        "http://[::127.0.0.1]",
        "http://[0000::0001]",
        "http://[::0:1]",
        "http://[0::1]",
        "http://[0:0:0:0:0:ffff:127.0.0.1]",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝IPv6 localhost: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

#[test]
fn attack_ipv6_scope_id() {
    // 攻击点：IPv6 scope ID（%符号）
    let attacks = vec!["http://[::1%25eth0]", "http://[fe80::1%2525eth0]"];

    for url in attacks {
        let result = validate_safe_url(url);
        // BATCH12-🔴-6 修复：scope ID 攻击必须断言被拒绝。
        assert!(
            result.is_err(),
            "应拒绝 IPv6 scope ID 攻击: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击3: 私有地址变体
// ============================================================================

#[test]
fn attack_private_ip_ranges() {
    // 攻击点：各种私有IP范围
    let attacks = vec![
        "http://10.0.0.1",
        "http://10.255.255.255",
        "http://172.16.0.1",
        "http://172.31.255.255",
        "http://192.168.0.1",
        "http://192.168.255.255",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝私有IP: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

#[test]
fn attack_link_local() {
    // 攻击点：链路本地地址
    let attacks = vec![
        "http://169.254.169.254", // AWS元数据
        "http://169.254.0.1",
        "http://169.254.255.255",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝链路本地: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击4: 特殊域名
// ============================================================================

#[test]
fn attack_internal_domains() {
    // 攻击点：内部域名
    let attacks = vec![
        "http://localhost",
        "http://localhost.localdomain",
        "http://svc.internal",
        "http://test.local",
        "http://app.localhost",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝内部域名: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击5: 用户信息绕过
// ============================================================================

#[test]
fn attack_userinfo() {
    // 攻击点：用户信息可能绕过检查
    let attacks = vec![
        "http://user@127.0.0.1",
        "http://user:pass@localhost",
        "http://admin@10.0.0.1/path",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝带用户信息的内部地址: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击6: 路径和查询绕过
// ============================================================================

#[test]
fn attack_path_traversal() {
    // 攻击点：路径遍历
    let attacks = vec![
        "http://example.com@127.0.0.1",
        "http://example.com%00@127.0.0.1",
        "http://example.com#.127.0.0.1",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        // BATCH12-🔴-6 修复：路径遍历攻击必须断言被拒绝。
        assert!(
            result.is_err(),
            "应拒绝路径遍历攻击: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击7: 协议绕过
// ============================================================================

#[test]
fn attack_protocol_switch() {
    // 攻击点：协议切换
    let attacks = vec![
        "ftp://127.0.0.1",
        "file:///etc/passwd",
        "gopher://127.0.0.1",
        "dict://127.0.0.1",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝非HTTP协议: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击8: 混合大小写
// ============================================================================

#[test]
fn attack_case_variations() {
    // 攻击点：大小写变体
    let attacks = vec![
        "HTTP://127.0.0.1",
        "Http://localhost",
        "hTtP://10.0.0.1",
        "HTTPS://192.168.1.1",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝大小写变体: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击9: 空白和特殊字符
// ============================================================================

#[test]
fn attack_whitespace() {
    // 攻击点：空白字符
    let attacks = vec![
        " http://127.0.0.1",
        "http://127.0.0.1 ",
        "http:// 127.0.0.1",
        "http://127.0.0.1\t",
        "\thttp://127.0.0.1",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        // BATCH12-🔴-6 修复：空白字符绕过必须断言被拒绝。
        assert!(
            result.is_err(),
            "应拒绝含空白字符的 URL: '{}'，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击10: 空和无效输入
// ============================================================================

#[test]
fn attack_empty_input() {
    // 攻击点：空输入
    let attacks = vec!["", " ", "  "];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝空输入: '{}'，但返回了: {:?}",
            url,
            result
        );
    }
}

#[test]
fn attack_no_scheme() {
    // 攻击点：缺少协议
    let attacks = vec!["127.0.0.1", "localhost", "//127.0.0.1"];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝无协议URL: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击11: 边界值
// ============================================================================

#[test]
fn attack_boundary_ips() {
    // 攻击点：边界IP地址
    let attacks = vec![
        "http://0.0.0.0",
        "http://255.255.255.255",
        "http://127.0.0.0",
        "http://127.255.255.255",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        // BATCH12-🔴-6 修复：边界 IP 必须断言被拒绝（0.0.0.0/127.0.0.0 等均为受限地址）。
        assert!(
            result.is_err(),
            "应拒绝边界 IP: {}，但返回了: {:?}",
            url,
            result
        );
    }
}

// ============================================================================
// 攻击12: 组合攻击
// ============================================================================

#[test]
fn attack_combined() {
    // 攻击点：组合多种技术
    let attacks = vec![
        "http://user:pass@127.0.0.1:8080/path?query=1#fragment",
        "http://[::1]:8080/path",
        "HTTP://LOCALHOST:80",
        "http://0x7f.0x0.0x0.0x1",
    ];

    for url in attacks {
        let result = validate_safe_url(url);
        assert!(
            result.is_err(),
            "应拒绝组合攻击: {}，但返回了: {:?}",
            url,
            result
        );
    }
}
