//! BMI2+ADX 自动优化版 CIOS
//!
//! 与 Rust baseline 代码完全相同，只是加了 target_feature
//! 让 LLVM 知道可以用 MULX/ADCX/ADOX 指令。验证 LLVM 自动优化是否够用。

// CIOS 内核（同 cios_core.rs）：const generic O/I ∈ 0..3，t 长 8、x/p 长 4，
// 索引恒在界内——编译期已证明安全的热核索引，文件级豁免。
#![allow(clippy::indexing_slicing)]

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
use crate::crypto::big_int::U256;

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline(always)]
fn add_mul_limb_adx(acc_limb: &mut u64, x: u64, y: u64, carry: u64) -> u64 {
    let product = (x as u128) * (y as u128);
    let lo = product as u64;
    let hi = (product >> 64) as u64;
    let (sum0, c0) = lo.overflowing_add(*acc_limb);
    let (sum1, c1) = sum0.overflowing_add(carry);
    *acc_limb = sum1;
    hi.wrapping_add(c0 as u64).wrapping_add(c1 as u64)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline(always)]
fn add_mul_vvw_4_at_adx<const O: usize>(t: &mut [u64; 8], x: &[u64; 4], y: u64) -> u64 {
    let c0 = add_mul_limb_adx(&mut t[O], x[0], y, 0);
    let c1 = add_mul_limb_adx(&mut t[O + 1], x[1], y, c0);
    let c2 = add_mul_limb_adx(&mut t[O + 2], x[2], y, c1);
    add_mul_limb_adx(&mut t[O + 3], x[3], y, c2)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline(always)]
fn montgomery_wbw_round_adx<const I: usize>(
    t: &mut [u64; 8],
    a: &[u64; 4],
    b_limb: u64,
    p: &[u64; 4],
    n0_inv: u64,
    carry: &mut u64,
) {
    let c1 = add_mul_vvw_4_at_adx::<I>(t, a, b_limb);
    let m = t[I].wrapping_mul(n0_inv);
    let c2 = add_mul_vvw_4_at_adx::<I>(t, p, m);
    let (sum, c) = super::cios_core::add64_with_carry(c1, c2, *carry);
    t[I + 4] = sum;
    *carry = c;
}

const SM9_P_WORDS: [u64; 4] = [
    0xE56F9B27E351457D,
    0x21F2934B1A7AEEDB,
    0xD603AB4FF58EC745,
    0xB640000002A3A6F1,
];

const fn inv_mod_2_64_odd_const(x: u64) -> u64 {
    let mut inv = 1u64;
    let mut i = 0;
    while i < 6 {
        inv = inv.wrapping_mul(2u64.wrapping_sub(x.wrapping_mul(inv)));
        i += 1;
    }
    inv
}

const SM9_N0_INV: u64 = inv_mod_2_64_odd_const(SM9_P_WORDS[0]).wrapping_neg();

/// # Safety
/// 调用者须确保 CPU 支持 BMI2+ADX：本函数整体标注 `#[target_feature(enable = "bmi2,adx")]`，
/// 使 LLVM 自由使用 MULX/ADCX/ADOX。函数体本身为纯 Rust 算术（无裸指针/asm），
/// `a`/`b`/`p` 为合法 `U256`；循环/`const generic` `I ∈ 0..3` 保证 `t`（局部 `[u64;8]`）
/// 的索引 `I` 与 `I+4 ≤ 7` 不越界。
///
/// BMI2+ADX 自动优化版 CIOS：与 baseline 代码完全相同，
/// 只是整体标注 target_feature，让 LLVM 自由使用 MULX/ADCX/ADOX。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
#[allow(dead_code)]
pub unsafe fn montgomery_mul_cios_bmi2_adx(a: &U256, b: &U256, p: &U256) -> U256 {
    let n0_inv = if p.words == SM9_P_WORDS {
        SM9_N0_INV
    } else {
        super::cios_core::montgomery_n0_inv(p)
    };
    let mut t = [0u64; 8];
    let mut carry = 0u64;
    montgomery_wbw_round_adx::<0>(&mut t, &a.words, b.words[0], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_adx::<1>(&mut t, &a.words, b.words[1], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_adx::<2>(&mut t, &a.words, b.words[2], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_adx::<3>(&mut t, &a.words, b.words[3], &p.words, n0_inv, &mut carry);
    super::cios_core::subtract_p_with_head([t[4], t[5], t[6], t[7]], carry, p)
}
