//! 有限域运算模块
//!
//! 提供多层有限域类型，用于 SM2/SM9 椭圆曲线运算：
//! - Fp：素数域（SM2/SM9 共用）
//! - Fp2：二次扩域（SM9 配对需要）
//! - Fp4：四次扩域（SM9 配对需要）
//! - Fp6：六次扩域（SM9 配对需要）
//! - Fp12：十二次扩域（SM9 Tate 配对的目标域）

pub mod fp;
pub mod fp12;
mod fp4;
mod fp6;
pub mod montgomery;
mod sm2_solinas;
#[cfg(target_arch = "x86_64")]
mod sm2_solinas_bmi2;

#[allow(unused)]
pub use sm2_solinas::sm2_fast_reduce;

/// SM2 模乘（256×256→512 宽乘 + Solinas 约简，运行时 BMI2/ADX 分发）。
///
/// x86_64 且 CPU 支持 BMI2+ADX 时走加速后端（LLVM 生成 MULX/ADCX/ADOX 双进位链），
/// 否则回退标量版（MUL/ADC，兼容所有平台）。正确性与标量版等价。
///
/// 参考 [rust_asm_crypto_research.md §2](file:///f:/datachain/pks-db/docs/research/rust_asm_crypto_research.md) 模式 M1。
#[inline(always)]
pub fn sm2_modmul_fused(
    a: &super::big_int::U256,
    b: &super::big_int::U256,
) -> super::big_int::U256 {
    #[cfg(target_arch = "x86_64")]
    {
        if !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("bmi2") && std::is_x86_feature_detected!("adx") {
            // SAFETY: `sm2_modmul_fused_bmi2` 仅使用 MULX/ADCX/ADOX 指令，要求 BMI2+ADX。
            // 进入此分支前已通过 `is_x86_feature_detected!("bmi2"/"adx")` 运行时检测，
            // 且 `force_scalar()` 为 false，CPU 支持得到保证；`a`/`b` 为合法对齐引用。
            return unsafe { sm2_solinas_bmi2::sm2_modmul_fused_bmi2(a, b) };
        }
    }
    sm2_solinas::sm2_modmul_fused_impl(a, b)
}

/// 标量版 SM2 模乘（无 BMI2/ADX），仅用于性能对比微基准。
///
/// #[doc(hidden)]：不对外暴露为正式 API，仅供 benchmark/example 直接调用对比。
#[doc(hidden)]
pub fn sm2_modmul_scalar_bench(
    a: &super::big_int::U256,
    b: &super::big_int::U256,
) -> super::big_int::U256 {
    sm2_solinas::sm2_modmul_fused_impl(a, b)
}

/// SM2 专用平方（a² mod p）。
///
/// 利用平方对称性，Phase 1 宽乘从 16 次降为 10 次 64-bit 乘法（省 37.5%）。
/// Phase 2 Solinas 约简与 `sm2_modmul_fused` 完全共享。
///
/// x86_64 且 CPU 支持 BMI2+ADX 时走加速后端（MULX/ADCX/ADOX 双进位链），
/// 否则回退标量版。正确性与标量版等价。
#[inline(always)]
pub fn sm2_modsqr_fused(a: &super::big_int::U256) -> super::big_int::U256 {
    #[cfg(target_arch = "x86_64")]
    {
        if !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("bmi2") && std::is_x86_feature_detected!("adx") {
            // SAFETY: `sm2_modsqr_fused_bmi2` 仅使用 MULX/ADCX/ADOX 指令，要求 BMI2+ADX。
            // 进入此分支前已通过 `is_x86_feature_detected!("bmi2"/"adx")` 运行时检测，
            // 且 `force_scalar()` 为 false，CPU 支持得到保证；`a` 为合法对齐引用。
            return unsafe { sm2_solinas_bmi2::sm2_modsqr_fused_bmi2(a) };
        }
    }
    sm2_solinas::sm2_modsqr_fused_impl(a)
}

/// 素数域元素
pub use fp::Fp;
/// 二次扩域元素
pub use fp::Fp2;
/// 四次扩域元素
pub use fp4::Fp4;
/// 六次扩域元素
pub use fp6::Fp6;
/// 十二次扩域元素
pub use fp12::Fp12;
/// 配对线函数稀疏表示
pub use fp12::LineEval;

#[cfg(test)]
mod sm2_solinas_tests;
