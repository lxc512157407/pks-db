//! SSRF 防护核心逻辑
//!
//! 内部安全检查函数，支持单元测试访问私有实现细节。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

// ===== 模块拆分（2026-09-26，自原 766 行单文件按层拆出）=====
// IP 安全判定基元（is_ip_unsafe + v4/v6 unsafe 地址判定）
mod ip_unsafe;
// IPv6 归一化与嵌入 v4 提取
mod ipv6_norm;
// host 提取与不安全判定（localhost/映射/简写）
mod host_check;
// IPv4 解析（inet_aton 变体）
mod ipv4_parse;
// IPv6 不安全判定
mod ipv6_check;

pub use host_check::*;
pub use ip_unsafe::*;
pub use ipv4_parse::*;
pub use ipv6_check::*;
pub use ipv6_norm::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod ssrf_edge_tests;
