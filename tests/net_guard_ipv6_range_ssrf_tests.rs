//! BugHunt-NetGuard-IPv6Range：net_guard SSRF 过滤器的 IPv6 地址段绕过（高维安全漏洞）
//!
//! 被测模块：`src/net_guard.rs::validate_safe_url` / `is_unsafe_host`。
//!
//! ## 被揭示的真实 SSRF 绕过（CRITICAL，源码 bug，铁律 9 真修）
//!
//! 过滤器拦截了 IPv4 的「未指定 / 链路本地 / 私有」段：
//!   - `0.0.0.0`（未指定）、`169.254.0.0/16`（链路本地，含云元数据 169.254.169.254）、
//!     `10/172.16-31/192.168`（私有）
//! 并拦截了 IPv6 回环 `::1`。**但漏掉了这三类的 IPv6 对应段**，导致绕过：
//!
//! | IPv4（已拦截） | IPv6 对应（本轮前被接受 = 绕过） | 解析后落点 |
//! |---------------|------------------------------|-----------|
//! | `0.0.0.0`     | `::`（全零，未指定）          | 本机/未指定（Linux 常路由到 lo） |
//! | `169.254.0.0/16` | `fe80::/10`（链路本地）    | 链路本地服务（IPv6 元数据/内网网关） |
//! | `10/172.16/192.168` | `fc00::/7`（唯一本地 ULA，含 fc00::/fd00::） | 内网 |
//!
//! 即 `http://[::]/`、`http://[fe80::1]/`、`http://[fc00::1]/` 等会被 **接受**，但解析后
//! 指向本机/内网——经典 resolver-vs-filter 差分：解析器认这些 IPv6 数值地址，过滤器不认。
//!
//! ## 附带修复（低危 usability bug）
//!
//! scheme 检测只认 4 种精确串（`http://`/`https://`/`HTTP://`/`HTTPS://`），
//! 漏掉 `HttP://`/`hTTps://` 等混合大小写——RFC 规定 scheme 大小写不敏感，
//! reqwest/getaddrinfo 也按不敏感解析，故合法安全 URL `HttP://api.openai.com` 被误拒。

use pks_db::net_guard::validate_safe_url;

fn assert_blocked(url: &str) {
    assert!(
        validate_safe_url(url).is_err(),
        "SSRF 绕过：受限目标应被拦截，却被接受: {url}"
    );
}

// ===========================================================================
// BUG-1：IPv6 未指定地址 :: （= 0.0.0.0 的 IPv6 对应，0.0.0.0 已被拦截）
// ===========================================================================

#[test]
fn ssrf_rejects_ipv6_unspecified_address() {
    // :: 全零（未指定）；0.0.0.0 已在 is_unsafe_host 拦截，:: 必须同等拦截
    assert_blocked("http://[::]/");
    assert_blocked("http://[::]");
    assert_blocked("http://[0:0:0:0:0:0:0:0]/");
}

// ===========================================================================
// BUG-2：IPv6 链路本地 fe80::/10（= 169.254/16 的 IPv6 对应，含云元数据风险）
// ===========================================================================

#[test]
fn ssrf_rejects_ipv6_link_local() {
    assert_blocked("http://[fe80::1]/");
    assert_blocked("http://[fe80::]/");
    // fe80::/10 范围上限 febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff
    assert_blocked("http://[febf::1]/");
    // fec0:: 不在 fe80::/10 内，不应被本规则误伤（仅断言不因 link-local 规则拦截；
    // 它可能因其它规则被拒，故这里只验证 fe80..febf 被拦）
}

#[test]
fn ssrf_rejects_ipv6_link_local_cloud_metadata_style() {
    // IPv6 链路本地可达链路本地服务（如 IPv6 元数据/内网网关）；任意 fe80:: 主机必须拦
    assert_blocked("http://[fe80::a9fe:a9fe]/"); // 形似 169.254.169.254 的 v6 链路本地
}

// ===========================================================================
// BUG-3：IPv6 唯一本地 fc00::/7（= IPv4 RFC1918 私有段 10/172.16/192.168）
// ===========================================================================

#[test]
fn ssrf_rejects_ipv6_unique_local_addresses() {
    // fc00::/7 覆盖 fc00:: 与 fd00::（后者为常见 ULA 分配）
    assert_blocked("http://[fc00::1]/");
    assert_blocked("http://[fd00::1]/");
    assert_blocked("http://[fdff:ffff::1]/");
}

// ===========================================================================
// 回归：安全 IPv6 仍须放行（修复不得误伤公网 IPv6）
// ===========================================================================

#[test]
fn safe_public_ipv6_still_allowed() {
    // Google Public DNS（公网）须放行
    assert!(validate_safe_url("http://[2001:4860:4860::8888]/").is_ok());
    // Cloudflare 公网 IPv6
    assert!(validate_safe_url("http://[2606:4700::6810:4e39]/").is_ok());
}

// ===========================================================================
// 回归：IPv4-mapped/compatible 的「十六进制冒号」形式仍被拦（ROUND-25 已修，不可回归）
// ===========================================================================

#[test]
fn ipv4_mapped_hex_colon_still_blocked() {
    assert_blocked("http://[::ffff:7f00:1]/"); // = 127.0.0.1
    assert_blocked("http://[::ffff:a9fe:a9fe]/"); // = 169.254.169.254 云元数据
    assert_blocked("http://[::7f00:1]/"); // compatible = 127.0.0.1
}

// ===========================================================================
// BUG-4：6to4 (2002::/16) 内嵌私有/回环 IPv4 —— 另一类「IPv6 外壳藏内网 IPv4」绕过
// ===========================================================================

/// 6to4 地址 `2002:XXYY:ZZWW::` 把 IPv4 X.Y.Z.W 编进 groups[1]:groups[2]，
/// 路由时封装回该 IPv4。内嵌私有/回环/链路本地 → SSRF 绕过（与 ::ffff:/:: compatible 同类，
/// 但 `ipv6_embedded_ipv4` 原只覆盖后两者，漏 6to4）。
#[test]
fn ssrf_rejects_6to4_embedded_private_ipv4() {
    // 2002:7f00:0001:: = 6to4(127.0.0.1) 回环
    assert_blocked("http://[2002:7f00:1::]/");
    assert_blocked("http://[2002:7f00:0001::]/");
    // 2002:a9fe:a9fe:: = 6to4(169.254.169.254) 云元数据
    assert_blocked("http://[2002:a9fe:a9fe::]/");
    // 2002:c0a8:0101:: = 6to4(192.168.1.1) 私有
    assert_blocked("http://[2002:c0a8:0101::]/");
    // 2002:0a00:0201:: = 6to4(10.0.2.1) 私有
    assert_blocked("http://[2002:0a00:0201::]/");
}

/// 6to4 内嵌**公网** IPv4 不得误伤（须放行，只拦私有/回环/链路本地）。
#[test]
fn sixtofour_embedded_public_ipv4_still_allowed() {
    // 2002:0808:0808:: = 6to4(8.8.8.8) 公网 → 放行
    assert!(
        validate_safe_url("http://[2002:0808:0808::]/").is_ok(),
        "6to4 内嵌公网 IPv4 不应被误拦"
    );
    // 2002:0808:0808:1234:: 也应放行（低位不影响 6to4 IPv4 提取）
    assert!(validate_safe_url("http://[2002:0808:0808:1::]/").is_ok());
}

// ===========================================================================
// 附带 bug：scheme 大小写不敏感（合法混合大小写安全 URL 不应被误拒）
// ===========================================================================

#[test]
fn mixed_case_scheme_for_safe_host_is_accepted() {
    // RFC：scheme 大小写不敏感；reqwest/getaddrinfo 按不敏感解析。
    // 合法安全 URL 不应因混合大小写 scheme 被误拒。
    assert!(
        validate_safe_url("HttP://api.openai.com/").is_ok(),
        "混合大小写 scheme 的合法安全 URL 不应被误拒"
    );
    assert!(validate_safe_url("hTTps://api.openai.com/").is_ok());
    // 混合大小写 scheme 指向受限目标仍须拦截（安全语义不因 scheme 大小写放松）
    assert_blocked("HttP://127.0.0.1");
    assert_blocked("hTTps://[::1]/");
}
