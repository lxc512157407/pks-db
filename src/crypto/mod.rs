//! 国密算法全自研实现 — 零外部依赖
//!
//! 基于公开国家标准文档：
//! - SM3: GB/T 32905-2016（王小云等，清华大学）
//! - SM4: GB/T 32907-2016（吕述望等，中科院）
//! - SM2: GB/T 32918.1~5-2016/2017（陈建华等，华大信安）
//! - SM9: GM/T 0044-2025（国家密码管理局）
//!
//! 所有算法均支持 GPU 批量加速（Vulkan Compute Shader，通过 gpu feature 启用）

pub mod big_int;
pub mod constant_time;
pub mod ec;
pub mod ec_ct;
pub mod ec_helpers;
pub mod ec_jacobian;
pub mod ec_rcb;
pub mod ec_tables;
pub mod field;
pub mod kdf;
pub mod retry;
pub mod rng;
pub mod sm2;
pub mod sm3;
pub mod sm4;
pub mod sm9;

// safegcd 模逆（S14.6）— 基于 crypto-bigint 0.7 的 thin wrapper，常驻主 crate
pub mod safegcd;

// hedged nonce（S14.3）— 确定性 + 随机扰动，抗 bad RNG + 抗故障注入
pub mod hedged_nonce;

// 重新导出核心类型
pub use sm2::Sm2KeyPair;
pub use sm3::Sm3Hash;
pub use sm4::Sm4Cipher;
pub use sm9::Sm9MasterKey;

#[cfg(test)]
mod crypto_bigint_boundary_tests;

#[cfg(test)]
mod crypto_boundary_tests;

#[cfg(test)]
mod crypto_constant_time_tests;


#[cfg(test)]
mod crypto_ec_tests;

#[cfg(test)]
mod crypto_fp_boundary_tests;

#[cfg(test)]
mod crypto_guard_guard_tests;

#[cfg(test)]
mod crypto_guard_integrity_tests;

#[cfg(test)]
mod crypto_guard_tests;

#[cfg(test)]
mod crypto_kdf_tests;

#[cfg(test)]
mod crypto_montgomery_wide_tests;

#[cfg(test)]
mod crypto_retry_tests;

#[cfg(test)]
mod crypto_rng_tests;

#[cfg(test)]
mod crypto_safegcd_tests;

#[cfg(test)]
mod crypto_sm2_encrypt_tests;

#[cfg(test)]
mod crypto_sm2_key_tests;

#[cfg(test)]
mod crypto_sm2_sign_coverage_supplement_tests;

#[cfg(test)]
mod crypto_sm3_core_tests;

#[cfg(test)]
mod crypto_sm3_hash_helpers_tests;

#[cfg(test)]
mod crypto_sm3_hash_tests;

#[cfg(test)]
mod crypto_sm34_boundary_tests;

#[cfg(test)]
mod crypto_sm4_gcm_tests;

#[cfg(test)]
mod crypto_sm9_frobenius_tests;

#[cfg(test)]
mod crypto_sm9_hash_hardening_tests;

#[cfg(test)]
mod crypto_sm9_session_tests;

#[cfg(test)]
mod crypto_u256_helpers_tests;

#[cfg(test)]
mod crypto_u256_tests;

#[cfg(test)]
mod crypto_u512_div_tests;

#[cfg(test)]
mod crypto_u512_tests;

#[cfg(test)]
mod plan0_crypto_tests;


#[cfg(test)]
mod round48_crypto_guard_boundary_tests;
