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

