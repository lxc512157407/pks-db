//! SM2 模乘 BMI2/ADX 加速后端（plan21 T17：MULX/ADCX/ADOX）。
//!
//! 原理：给同一套 schoolbook + Solinas 约简逻辑加 `#[target_feature(enable = "bmi2,adx")]`，
//! 让 LLVM 把 u128 大数乘编译为 MULX（无符号乘，不破坏进位标志），
//! 把 u128 加法的进位链编译为 ADCX（CF）+ ADOX（OF）双链并行，缩短依赖链延迟。
//!
//! 逻辑与标量版 `sm2_modmul_fused_impl` 完全相同，仅 target_feature 标注不同。
//! `sm2_modmul_fused_impl` 自身是 `#[inline(always)]`，内联进本函数体后，
//! 整段代码受本函数的 `target_feature(enable = "bmi2,adx")` 约束，
//! LLVM 为两个调用点生成不同的指令版本：
//! - BMI2 调用点 → MULX + ADCX/ADOX（双进位链并行）
//! - 标量调用点 → MUL + ADC（兼容所有 x86_64）
//!
//! 注意：`#[target_feature]` 不允许 `#[inline(always)]`（Rust issue #145574），
//! 故只用 `#[inline]`；但因被调用方 `sm2_modmul_fused_impl` 强制内联，
//! 本函数体内部已完整展开，target_feature 指令选择对函数体内部有效。
//!
//! 运行时分发见 `super::mod::sm2_modmul_fused`（`is_x86_feature_detected` 检测 BMI2+ADX）。
//! 参考：[rust_asm_crypto_research.md](file:///f:/datachain/pks-db/docs/research/rust_asm_crypto_research.md) §2.3。

use super::sm2_solinas::{sm2_modmul_fused_impl, sm2_modsqr_fused_impl};
use crate::crypto::big_int::U256;

/// BMI2/ADX 加速版 SM2 模乘（256×256 + Solinas 约简）。
///
/// 纯逻辑代理：调用 `sm2_modmul_fused_impl`（`#[inline(always)]`），
/// 内联后整段代码受本函数的 `target_feature(enable = "bmi2,adx")` 约束，
/// LLVM 自动选用 MULX/ADCX/ADOX 指令。无手写 intrinsics，正确性与标量版等价。
///
/// # Safety
/// 调用者需确保 CPU 支持 BMI2 + ADX（由 `sm2_modmul_fused` 运行时分发保证）。
#[target_feature(enable = "bmi2,adx")]
#[inline]
pub(crate) unsafe fn sm2_modmul_fused_bmi2(a: &U256, b: &U256) -> U256 {
    sm2_modmul_fused_impl(a, b)
}

/// BMI2/ADX 加速版 SM2 专用平方（10 次乘法 + Solinas 约简）。
///
/// 与 `sm2_modmul_fused_bmi2` 同理：`#[inline(always)]` 内联后，
/// `target_feature(enable = "bmi2,adx")` 约束让 LLVM 选用 MULX/ADCX/ADOX。
///
/// # Safety
/// 调用者需确保 CPU 支持 BMI2 + ADX（由 `sm2_modsqr_fused` 运行时分发保证）。
#[target_feature(enable = "bmi2,adx")]
#[inline]
pub(crate) unsafe fn sm2_modsqr_fused_bmi2(a: &U256) -> U256 {
    sm2_modsqr_fused_impl(a)
}
