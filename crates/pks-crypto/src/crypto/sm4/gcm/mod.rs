//! SM4-GCM 认证加密模式
//!
//! 基于 GB/T 36624-2018 / NIST SP 800-38D，实现 GCM 模式：
//! - CTR 模式加密数据
//! - GHASH 计算认证标签（含 AAD）
//! - 96-bit 随机 nonce
//!
//! S2.6: 强制支持 AAD（关联数据认证），禁止裸 GCM 无 AAD 模式。
//! S2.18: 从原单文件 `sm4.rs`（现 `sm4/mod.rs`）拆分至本文件，主文件 ≤ 300 行。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
#![allow(clippy::expect_used)]
use super::super::constant_time::constant_time_eq;
use super::super::rng;
use super::Sm4Cipher;
use crate::error::{PksError, PksResult};

mod cipher_gcm;
mod ghash;

pub use cipher_gcm::*;
pub use ghash::*;

#[cfg(test)]
mod coverage_tests;
