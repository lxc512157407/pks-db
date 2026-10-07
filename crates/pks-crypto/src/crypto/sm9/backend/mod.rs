//! SM9 多后端架构（Plan 21 §S21.9）
//!
//! 参照 curve25519-dalek 的多后端设计，提供三层实现：
//! - serial: 纯 Rust 标量实现（兜底，所有平台）
//! - avx2: x86_64 AVX2 + BMI2 + ADX 优化（4-limb 并行）
//! - neon: AArch64 NEON 优化（ARM 平台）
//!
//! 运行时通过 cpufeatures 自动检测 CPU 特性并选择最优后端。

use crate::crypto::big_int::U256;
use crate::crypto::field::montgomery::{Fp2Mont, FpMont};

pub mod cmov;
pub mod serial;

#[cfg(target_arch = "x86_64")]
pub mod avx2;

/// Fp2 乘法的运行时分发入口
///
/// 自动检测 AVX2 支持，可用时使用 AVX2 优化，否则回退到标量实现。
#[inline(always)]
pub fn fp2_mul(a: &Fp2Mont, b: &Fp2Mont) -> Fp2Mont {
    #[cfg(target_arch = "x86_64")]
    {
        cpufeatures::new!(avx2_cap, "avx2", "bmi2", "adx");
        if avx2_cap::get() {
            // SAFETY: `fp2_mul_avx2` 要求 AVX2+BMI2+ADX，进入此分支前已通过
            // `cpufeatures::new!(avx2_cap, "avx2","bmi2","adx")` 运行时检测保证 CPU 支持；
            // `a`/`b` 为合法 `Fp2Mont`，满足该 unsafe fn 的 # Safety 约定。
            return unsafe { avx2::fp2_mul_avx2(a, b) };
        }
    }
    serial::fp2_mul_serial(a, b)
}

/// Fp2 平方的运行时分发入口
#[inline(always)]
pub fn fp2_sqr(a: &Fp2Mont) -> Fp2Mont {
    #[cfg(target_arch = "x86_64")]
    {
        cpufeatures::new!(avx2_cap, "avx2", "bmi2", "adx");
        if avx2_cap::get() {
            // SAFETY: `fp2_sqr_avx2` 要求 AVX2+BMI2+ADX，进入此分支前已通过
            // `cpufeatures::new!(avx2_cap, "avx2","bmi2","adx")` 运行时检测保证 CPU 支持；
            // `a` 为合法 `Fp2Mont`，满足该 unsafe fn 的 # Safety 约定。
            return unsafe { avx2::fp2_sqr_avx2(a) };
        }
    }
    serial::fp2_sqr_serial(a)
}

/// 常量时间条件选择（黑盒 asm! 实现，防侧信道）
///
/// 如果 mask == 0，返回 a；如果 mask == u64::MAX，返回 b。
/// 其他 mask 值产生未定义结果。
#[inline(always)]
pub fn cmov_u64(a: u64, b: u64, mask: u64) -> u64 {
    cmov::cmov_u64_asm(a, b, mask)
}

/// U256 的常量时间条件选择
#[inline(always)]
pub fn cmov_u256(a: &U256, b: &U256, mask: u64) -> U256 {
    let mut words = [0u64; 4];
    for i in 0..4 {
        words[i] = cmov_u64(a.words[i], b.words[i], mask);
    }
    U256 { words }
}

/// FpMont 的常量时间条件选择
#[inline(always)]
pub fn cmov_fp(a: &FpMont, b: &FpMont, mask: u64) -> FpMont {
    use crate::crypto::big_int::U256;
    let v = cmov_u256(&a.v, &b.v, mask);
    FpMont::from_montgomery_raw(v, a.p)
}

/// Fp2Mont 的常量时间条件选择
#[inline(always)]
pub fn cmov_fp2(a: &Fp2Mont, b: &Fp2Mont, mask: u64) -> Fp2Mont {
    Fp2Mont {
        a: cmov_fp(&a.a, &b.a, mask),
        b: cmov_fp(&a.b, &b.b, mask),
        p: a.p,
    }
}
