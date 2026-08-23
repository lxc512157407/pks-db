//! SM2 椭圆曲线公钥密码算法模块
//!
//! 基于 GB/T 32918.1~5-2016/2017 国家标准
//! - 数字签名（Part 2）
//! - 密钥交换（Part 3）
//! - 公钥加密（Part 4）
//!
//! 依赖：big_int、field、ec、sm3（全部自研）
//!
//! 实现成熟度: [Full]

#[cfg(feature = "sm2-pki")]
mod der_util;
mod encrypt;
mod gpu_verify;
mod key;
#[cfg(feature = "sm2-pki")]
mod pkcs8;
mod sign;
#[cfg(feature = "sm2-pki")]
mod spki;

/// SM2 私钥解密
pub use encrypt::sm2_decrypt;
/// SM2 密钥交换（简化版 ECDH）
pub use encrypt::sm2_ecdh;
/// SM2 公钥加密
pub use encrypt::sm2_encrypt;
/// GPU 批量验签（同公钥场景）
pub use gpu_verify::batch_verify_same_pubkey_gpu;
/// SM2 默认用户标识
pub use key::DEFAULT_ID;
/// SM2 密钥对
pub use key::Sm2KeyPair;
/// 计算用户标识杂凑值 ZA
pub use key::compute_za;
/// SM2 PKCS#8 PEM 导入导出（sm2-pki feature）
#[cfg(feature = "sm2-pki")]
pub use pkcs8::{export_pkcs8_pem, import_pkcs8_pem};
/// SM2 数字签名
pub use sign::Sm2Signature;
/// SM2 SPKI PEM 导入导出（sm2-pki feature）
#[cfg(feature = "sm2-pki")]
pub use spki::{export_spki_pem, import_spki_pem};
