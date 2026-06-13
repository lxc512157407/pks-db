/// SM9 基于标识的密码算法模块
///
/// 基于 GM/T 0044-2025 国家标准
/// - 基于标识的数字签名（无需证书）
/// - 基于标识的密钥封装/解封
/// - 基于标识的密钥交换
///
/// 数学基础：椭圆曲线上的 Tate 配对
/// 曲线：y² = x³ + b (mod p)，嵌入次数 k=12
/// 配对：e(P, Q) ∈ GT（Fp12 目标群）

mod key;
mod sign;
mod wrap;
mod pairing;

/// SM9 主密钥（KGC）
pub use key::Sm9MasterKey;
/// SM9 用户私钥
pub use key::Sm9UserKey;
/// SM9 签名
pub use sign::Sm9Signature;
/// SM9 密钥封装
pub use wrap::sm9_wrap;
/// SM9 密钥解封
pub use wrap::sm9_unwrap;
/// SM9 椭圆曲线标量乘法
pub use pairing::scalar_mul_ec;
/// SM9 标量乘法（使用默认曲线参数）
pub use pairing::scalar_mul_ec_public;
/// SM9 点加法
pub use pairing::ec_add;

#[cfg(test)]
#[path = "../sm9_tests.rs"]
mod sm9_tests;
