//! SM3 密码杂凑算法模块
//!
//! 纯 Rust 实现，零外部依赖。
//! 256 位输出，与 SHA-256 同族但常数、布尔函数、置换函数不同。
//!
//! 参考：国家密码管理局发布的 SM3 标准文档（GB/T 32905-2016）。
//!
//! 实现成熟度: [Full]

mod avx2;
mod core;
mod hash;
mod hash_helpers;
mod optimization;

/// SM3 哈希计算实例
pub use hash::Sm3Hash;
/// HMAC-SM3 函数
pub use hash_helpers::hmac_sm3;
