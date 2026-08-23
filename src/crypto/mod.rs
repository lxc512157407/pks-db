//! 国密算法全自研实现 — 零外部依赖（域已迁出，本模块为薄 re-export 门面）
//!
//! Plan34 S2-2：crypto 域 113 文件整迁 crates/pks-crypto（SM2/SM3/SM4/SM9
//! + big_int/field/ec/kdf/safegcd/hedged_nonce + SM 面批量计算 sm_api_gpu）。
//! 本模块保持全库 `crate::crypto::` 引用零改动；rng（通用 CSPRNG，
//! session/选举也用）随域常驻 pks-crypto。
//!
//! 原 Feature 门控语义（crypto-gm）不变：关掉 = 纯明文存储 + API Key 认证。
//!
//! # 跨域集成测试（留根包）
//!
//! 以下测试引用 storage::crypto_guard / storage::pipeline_core（crypto ×
//! storage 跨域），S3 随 crypto_guard 归位时再迁。

pub use pks_crypto::crypto::*;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_guard_guard_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_guard_integrity_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_guard_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod round48_crypto_guard_boundary_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_deep_bug_verification_tests;
