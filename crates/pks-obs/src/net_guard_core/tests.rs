use super::*;



#[allow(clippy::cognitive_complexity)]

#[test]

fn is_ip_unsafe_flags_internal_and_allows_public() {

    // IPv4 受限

    assert!(is_ip_unsafe("127.0.0.1".parse().unwrap()));

    assert!(is_ip_unsafe("10.0.0.1".parse().unwrap()));

    assert!(is_ip_unsafe("192.168.1.1".parse().unwrap()));

    assert!(is_ip_unsafe("172.20.0.1".parse().unwrap()));

    assert!(is_ip_unsafe("169.254.169.254".parse().unwrap()));

    assert!(is_ip_unsafe("0.0.0.0".parse().unwrap()));

    // IPv4 公网安全

    assert!(!is_ip_unsafe("93.184.216.34".parse().unwrap()));

    assert!(!is_ip_unsafe("8.8.8.8".parse().unwrap()));

    // IPv6 受限

    assert!(is_ip_unsafe("::1".parse().unwrap()));

    assert!(is_ip_unsafe("::".parse().unwrap()));

    assert!(is_ip_unsafe("fe80::1".parse().unwrap()));

    assert!(is_ip_unsafe("fd00::1".parse().unwrap()));

    assert!(is_ip_unsafe("::ffff:169.254.169.254".parse().unwrap()));

    assert!(is_ip_unsafe("::ffff:127.0.0.1".parse().unwrap()));

    // IPv6 公网安全

    assert!(!is_ip_unsafe(

        "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()

    ));

    assert!(!is_ip_unsafe("2001:4860:4860::8888".parse().unwrap()));

}



#[test]

fn is_ipv4_unsafe_addr_allows_safe_ranges() {

    assert!(!is_ipv4_unsafe_addr("8.8.8.8".parse().unwrap()));

    assert!(!is_ipv4_unsafe_addr("1.1.1.1".parse().unwrap()));

    assert!(!is_ipv4_unsafe_addr("100.100.100.100".parse().unwrap()));

    assert!(is_ipv4_unsafe_addr("192.0.2.1".parse().unwrap()));

    assert!(is_ipv4_unsafe_addr("10.0.0.1".parse().unwrap()));

}



#[test]

fn is_ipv6_unsafe_addr_blocks_loopbacks() {

    assert!(is_ipv6_unsafe_addr(&"::1".parse().unwrap()));

    assert!(is_ipv6_unsafe_addr(&"::".parse().unwrap()));

    assert!(is_ipv6_unsafe_addr(&"fe80::1".parse().unwrap()));

    assert!(is_ipv6_unsafe_addr(&"fd00::1".parse().unwrap()));

    assert!(is_ipv6_unsafe_addr(&"::ffff:127.0.0.1".parse().unwrap()));

    assert!(is_ipv6_unsafe_addr(

        &"::ffff:169.254.169.254".parse().unwrap()

    ));

}



#[test]

fn is_unsafe_host_blocks_internal_domains() {

    assert!(is_unsafe_host("localhost"));

    assert!(is_unsafe_host("127.0.0.1"));

    assert!(is_unsafe_host("0.0.0.0"));

    assert!(is_unsafe_host("::1"));

    assert!(is_unsafe_host("example.local"));

    assert!(is_unsafe_host("test.internal"));

    assert!(is_unsafe_host("svc.cluster.local"));

    assert!(is_unsafe_host("169.254.169.254"));

}



#[test]

fn is_unsafe_ipv6_normalization_blocks_evasion_attempts() {

    assert!(is_unsafe_ipv6("[::]"));

    assert!(is_unsafe_ipv6("[::ffff:0]"));

    assert!(is_unsafe_ipv6("[0::]"));

    assert!(is_unsafe_ipv6("[0::1]"));

    assert!(is_unsafe_ipv6("[::ffff:127.0.0.1]"));

}



#[test]

fn ipv6_normalization_simplifies_canonical_forms() {

    // Compressed addresses stay compressed

    assert_eq!(normalize_ipv6("2001:db8::1"), "2001:db8::1");

    assert_eq!(normalize_ipv6("2001:0db8::1"), "2001:db8::1");

    assert_eq!(normalize_ipv6("::1"), "::1");

    // IPv4-mapped addresses with embedded IPv4 parts

    assert_eq!(normalize_ipv6("::ffff:c000:280"), "::ffff:c000:280");

    assert_eq!(normalize_ipv6("::ffff:127.0.0.1"), "::ffff:127.0.0.1");

}



#[test]

fn check_ipv4_treats_numeric_ip_as_ipv4_mapped_ipv6_unsafe() {

    assert!(check_ipv4("127.0.0.1").unwrap());

    assert!(check_ipv4("0.0.0.0").unwrap());

    assert!(check_ipv4("192.168.0.1").unwrap());

    assert!(check_ipv4("10.0.0.1").unwrap());

    assert!(check_ipv4("169.254.169.254").unwrap());

    assert!(!check_ipv4("93.184.216.34").unwrap());

}



#[test]

fn ipv6_embedded_ipv4_blocks_link_local() {

    assert!(ipv6_embedded_ipv4("[::ffff:127.0.0.1]").is_some());

    assert!(ipv6_embedded_ipv4("[::ffff:192.168.1.1]").is_some());

    assert!(ipv6_embedded_ipv4("[::ffff:0.0.0.0]").is_some());

    assert!(ipv6_embedded_ipv4("[::ffff:10.0.0.1]").is_some());

    assert!(ipv6_embedded_ipv4("[::ffff:8.8.8.8]").is_none());

}

