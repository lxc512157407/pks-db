/// SM2 椭圆曲线公钥密码算法模块
///
/// 基于 GB/T 32918.1~5-2016/2017 国家标准
/// - 数字签名（Part 2）
/// - 密钥交换（Part 3）
/// - 公钥加密（Part 4）
///
/// 依赖：big_int、field、ec、sm3（全部自研）

mod key;
mod sign;
mod encrypt;

/// SM2 密钥对
pub use key::Sm2KeyPair;
/// SM2 数字签名
pub use sign::Sm2Signature;
/// SM2 公钥加密
pub use encrypt::sm2_encrypt;
/// SM2 私钥解密
pub use encrypt::sm2_decrypt;
/// SM2 密钥交换（简化版 ECDH）
pub use encrypt::sm2_ecdh;
/// 计算用户标识杂凑值 ZA
pub use key::compute_za;

#[cfg(test)]
#[path = "../sm2_tests.rs"]
mod sm2_tests;
