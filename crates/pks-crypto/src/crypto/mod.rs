//! 国密算法全自研实现 — 零外部依赖
//!
//! 基于公开国家标准文档：
//! - SM3: GB/T 32905-2016（王小云等，清华大学）
//! - SM4: GB/T 32907-2016（吕述望等，中科院）
//! - SM2: GB/T 32918.1~5-2016/2017（陈建华等，华大信安）
//! - SM9: GM/T 0044-2025（国家密码管理局）
//!
//! 所有算法均支持 GPU 批量加速（Vulkan Compute Shader，通过 gpu feature 启用）
//!
//! # Feature 门控（crypto-gm）
//!
//! 国密算法层（SM2/SM3/SM4/SM9 + big_int/field/ec/kdf/safegcd 等基础设施）
//! 受 `crypto-gm` feature 门控。关掉 = 纯明文存储 + API Key 认证（无国密）。
//! `rng`（通用 CSPRNG，session/选举也用）始终常驻，不随国密关闭。

/// 通用 CSPRNG —— session token / 选举随机数等非加密用途也依赖，始终常驻。
pub mod rng;

#[cfg(feature = "crypto-gm")]
pub mod big_int;
#[cfg(feature = "crypto-gm")]
pub mod constant_time;
#[cfg(feature = "crypto-gm")]
pub mod ec;
#[cfg(feature = "crypto-gm")]
pub mod ec_ct;
#[cfg(feature = "crypto-gm")]
pub mod ec_helpers;
#[cfg(feature = "crypto-gm")]
pub mod ec_jacobian;
#[cfg(feature = "crypto-gm")]
pub mod ec_rcb;
#[cfg(feature = "crypto-gm")]
pub mod ec_tables;
#[cfg(feature = "crypto-gm")]
pub mod field;
#[cfg(feature = "crypto-gm")]
pub mod kdf;
#[cfg(feature = "crypto-gm")]
pub mod retry;
#[cfg(feature = "crypto-gm")]
pub mod sm2;
#[cfg(feature = "crypto-gm")]
pub mod sm3;
#[cfg(feature = "crypto-gm")]
pub mod sm4;
#[cfg(feature = "crypto-gm")]
pub mod sm9;

// safegcd 模逆（S14.6）— 基于 crypto-bigint 0.7 的 thin wrapper
#[cfg(feature = "crypto-gm")]
pub mod safegcd;

// hedged nonce（S14.3）— 确定性 + 随机扰动，抗 bad RNG + 抗故障注入
#[cfg(feature = "crypto-gm")]
pub mod hedged_nonce;

// 重新导出核心类型（仅 crypto-gm 启用时）
#[cfg(feature = "crypto-gm")]
pub use sm2::Sm2KeyPair;
#[cfg(feature = "crypto-gm")]
pub use sm3::Sm3Hash;
#[cfg(feature = "crypto-gm")]
pub use sm4::Sm4Cipher;
#[cfg(feature = "crypto-gm")]
pub use sm9::Sm9MasterKey;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_bigint_boundary_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_boundary_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_constant_time_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_ec_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_fp_boundary_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_kdf_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_montgomery_wide_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_retry_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_rng_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_safegcd_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm2_encrypt_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm2_key_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm2_sign_coverage_supplement_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm3_core_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm3_hash_helpers_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm3_hash_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm34_boundary_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm4_gcm_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm9_frobenius_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_ec_jacobian_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_ec_ct_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm9_pairing_correctness_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm9_hash_hardening_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm9_session_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_u256_helpers_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_u256_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_u512_div_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_u512_tests;

#[cfg(all(test, feature = "crypto-gm"))]
mod plan0_crypto_tests;


// SM 面批量计算入口（Plan34 S2-2 随 crypto 域自根包 storage::gpu/sm_api_gpu.rs 迁入）：
// CPU fallback 依赖本 crate 域内原语（U256/Sm2Curve/Fp/Sm3Hash），GPU 分支引 pks_gpu。
#[cfg(feature = "crypto-gm")]
mod sm_api_gpu;
#[cfg(feature = "crypto-gm")]
pub use sm_api_gpu::{batch_sm2_scalar_mul, batch_sm3_hash, batch_sm9_scalar_mul};

// Plan34 S2-2 随迁复活：以下三个测试文件在根包期无 mod 声明（死文件），
// 纯 crypto 域自包含（仅 crate::crypto/crate::error 引用），随域迁入补挂载。
#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_field_bug_hunt;

#[cfg(all(test, feature = "crypto-gm"))]
mod crypto_sm2_solinas_diagnostic;

#[cfg(all(test, feature = "crypto-gm"))]
mod round23_crypto_boundary_tests;
