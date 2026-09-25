//! SM9 基于标识的密码算法模块
//!
//! 基于 GM/T 0044-2025 国家标准
//! - 基于标识的数字签名（无需证书）
//! - 基于标识的密钥封装/解封
//! - 基于标识的密钥交换
//!
//! 数学基础：椭圆曲线上的 R-ate 配对
//! 曲线：y² = x³ + b (mod p)，嵌入次数 k=12
//! 配对：e(P, Q) ∈ GT（Fp12 目标群）
//!
//! 实现成熟度: [Full]（配对核心算法已实现；G2 群运算已修复并通过 on-curve
//! 验证 + 配对双线性验证 + KAT。hash_to_g2 已移除（A-57 / CV-2-4），废弃未使用
//! 且存在 cofactor 子群攻击风险，不再恢复；sm9_pairing_correctness_tests 8/8
//! + sm9_kat_tests 8/8 全绿）

/// CP-ABE 密文策略属性基加密（W11，简化实现 [Partial]）
pub mod cp_abe;
pub mod g2;
#[doc(hidden)]
pub mod g2_helpers;
pub mod hash;
mod key;
mod pairing;
mod session;
mod sign;
#[cfg(test)]
#[path = "task4_throughput_tests.rs"]
mod task4_throughput_tests;
mod wrap;

/// SM9 多后端架构（Plan 21 §S21.9）
/// - serial: 纯 Rust 标量实现（兜底）
/// - avx2: x86_64 AVX2 + BMI2 + ADX 优化
/// - cmov: 常量时间条件选择（asm! 黑盒）
///
/// ⚠️ **整个 backend 模块已禁用（2026-06-29，铁律 10 死代码清理）**：
/// `avx2.rs` 使用了错误的 `_mulx_u64`/`_addcarry_u64` API 签名（参数数量不匹配）、
/// 访问了 `Fp2Mont` 的私有字段、`serial.rs` 引用了私有 module `types`——
/// 整个 backend 从未真正编译通过。且全代码库无任何位置引用
/// `sm9::backend::*`（所有 SM9 运算走 `montgomery` 模块的 CIOS 实现）。
/// 默认禁用避免阻塞 crate 编译；保留源文件待后续真实修复 AVX2 backend。
#[doc(hidden)]
// #[cfg(feature = "sm9-backend")]
// pub mod backend;
mod backend_disabled {}

/// SM9 G2 点类型
pub use g2::EcPoint2;
/// SM9 G2 点运算
pub use g2::{
    ec2_add, ec2_double, ec2_is_on_curve, ec2_scalar_mul, g2_generator, twist_b_prime, twist_xi,
};
/// SM9 主密钥（KGC）
pub use key::Sm9MasterKey;
/// SM9 用户私钥
pub use key::Sm9UserKey;
/// Benchmark 专用：验签热路径 Montgomery 全链路配对
#[doc(hidden)]
pub use pairing::bench_verify_pairing_mont;
/// SM9 点加法
pub use pairing::ec_add;
/// Jacobian 射影坐标类型（测试可见，铁律17 方案2）
#[doc(hidden)]
pub use pairing::jacobian::{G1Jacobian, G2Jacobian};
/// SM9 椭圆曲线标量乘法
pub use pairing::scalar_mul_ec;
/// SM9 标量乘法（使用默认曲线参数）
pub use pairing::scalar_mul_ec_public;
/// SM9 R-ate 配对 e(P, Q)：G1 × G2 → GT
pub use pairing::sm9_pairing;
/// SM9 配对可用性检查
pub use pairing::sm9_pairing_available;
/// SM9 R-ate 配对（G1×G1，调试用）
pub use pairing::sm9_pairing_g1;
/// 最终幂指数 Montgomery 域版本（测试可见，铁律17 方案2）
#[doc(hidden)]
pub use pairing::{final_exponentiation_from_mont, gt_pow_mont};
pub use pairing::final_exp_mont::final_exponentiation_mont;
pub use pairing::miller_loop::miller_loop_r_ate;
/// G1 固定基标量乘与生成元（测试可见，铁律17 方案2）
#[doc(hidden)]
pub use pairing::{g1_generator, scalar_mul_p1_public, scalar_mul_p1_secret_window};
/// G2 Frobenius 映射（测试可见，铁律17 方案2）
#[doc(hidden)]
pub use pairing::{g2_frobenius_p, g2_frobenius_p2_neg};
/// SM9 事务级短生命周期缓存上下文
pub use session::Sm9Session;
/// SM9 签名
pub use sign::Sm9Signature;
/// SM9 密钥解封
pub use wrap::sm9_unwrap;
/// SM9 密钥封装
pub use wrap::sm9_wrap;
