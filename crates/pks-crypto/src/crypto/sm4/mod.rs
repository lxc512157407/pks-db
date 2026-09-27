//! SM4 分组密码算法 — 纯 Rust 自研实现
//!
//! 基于 GB/T 32907-2016 国家标准。
//!
//! # 实现版本选择（按安全性/性能权衡）
//!
//! | Feature | 实现方式 | 单块吞吐 | 安全性 | 适用场景 |
//! |---------|---------|---------|--------|---------|
//! | 默认 | bitsliced 常量时间 | 1.6 MB/s | ✅ 抗缓存时序攻击 | 金融/支付/高安全场景 |
//! | `sm4-table-sbox` | T-table（S-box+L 合并查表） | ~183 MB/s | ⚠️ 有时序风险 | 内部服务/非敏感数据 |
//! | `sm4-table-sbox` + `sm4-avx2` | AVX2 gather 8 块并行 | ~487 MB/s | ⚠️ 有时序风险 | x86_64 批量加密 |
//!
//! ## 性能对比（实测，rustc -O -C target-cpu=native，3 次热运行中位数）
//!
//! | 指标 | bitsliced（默认） | 查表 S-box | T-table | AVX2 gather |
//! |------|------------------|-----------|---------|-------------|
//! | 单块耗时 | 9,300 ns | 124 ns | ~87 ns | ~33 ns |
//! | 吞吐量 | 1.6 MB/s | 128.8 MB/s | ~183 MB/s | ~487 MB/s |
//! | 提升倍数 | 1.0x | 80.5x | ~114x | ~304x |
//!
//! ## T-table 优化原理
//!
//! 将 S-box（τ）与线性变换（L）合并为 4 个 1KB 预计算表（共 4KB），
//! 每轮从 ~48 条指令（4 次查表 + 4 次 rotate + 4 次 XOR）降到 ~7 条
//! 指令（4 次查表 + 3 次异或），transform 单操作提升 1.55-1.93x。
//!
//! ## AVX2 批量并行原理
//!
//! 利用 `VPGATHERDD` 指令将 8 个块的 T-table 查表压缩到 4 条 SIMD 指令，
//! 8 个块共享轮密钥广播，32 轮 Feistel 循环完全并行。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
pub mod gcm;
pub mod sbox_bitsliced;
pub mod xts;

#[cfg(feature = "sm4-table-sbox")]
pub mod sbox_table;

#[cfg(feature = "sm4-table-sbox")]
pub mod ttable;

#[cfg(all(
    feature = "sm4-avx2",
    feature = "sm4-table-sbox",
    target_arch = "x86_64"
))]
pub mod avx2;

#[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
pub mod sbox_avx2_ct;

mod padding;



/// 系统参数 FK
const FK: [u32; 4] = [0xA3B1BAC6, 0x56AA3350, 0x677D9197, 0xB27022DC];

#[doc(hidden)]
pub use padding::{pkcs7_pad, pkcs7_unpad};

/// 固定参数 CK（32 个）
pub(crate) const CK: [u32; 32] = [
    0x00070e15, 0x1c232a31, 0x383f464d, 0x545b6269, 0x70777e85, 0x8c939aa1, 0xa8afb6bd, 0xc4cbd2d9,
    0xe0e7eef5, 0xfc030a11, 0x181f262d, 0x343b4249, 0x50575e65, 0x6c737a81, 0x888f969d, 0xa4abb2b9,
    0xc0c7ced5, 0xdce3eaf1, 0xf8ff060d, 0x141b2229, 0x30373e45, 0x4c535a61, 0x686f767d, 0x848b9299,
    0xa0a7aeb5, 0xbcc3cad1, 0xd8dfe6ed, 0xf4fb0209, 0x10171e25, 0x2c333a41, 0x484f565d, 0x646b7279,
];

mod cipher;
mod round;

pub use cipher::*;
pub(crate) use round::*;

#[cfg(test)]
mod coverage_tests;
