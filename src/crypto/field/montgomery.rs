//! Fp 快速模乘 — Barrett 约简 + MULX 加速宽乘
//!
//! 策略:
//!   - x86_64 + BMI2: MULX 指令加速 256×256→512 宽乘
//!   - 所有平台: Barrett 约简 (O(n) 乘法) 替代二进制长除法 (O(n²) 除法)
//!
//! Barrett 约简原理:
//!   μ = ⌊2^512 / p⌋,  w = a·b (512-bit)
//!   q = ⌊(w ≫ 256)·μ ≫ 256⌋,  r = w - q·p,  r ∈ [0, 3p)
//!   最多减 2 次 p

use super::super::big_int::{U256, U512};

// ═══════════════════════════════════════════════════════════════
// Barrett 常量（SM9 BN256 模数 p）
// ═══════════════════════════════════════════════════════════════

/// μ = ⌊2^512 / p⌋，p 为 SM9 BN256 素数
///
/// p = 0xB6400000_02A3A6F1_D603AB4F_F58EC745_21F2934B_1A7AEEDB_E56F9B27_E351457D
///
/// μ 为 257 位，存储为 [u64; 5]（低 64 位在前）
const MU: [u64; 5] = [
    0x5A691106F4BDE2FE,
    0x46C17FEFB6518782,
    0x08F32AEADEDB35EF,
    0x9FC52B32F84B49AA,
    0x0000000000000001,
];

// ═══════════════════════════════════════════════════════════════
// Barrett 约简
// ═══════════════════════════════════════════════════════════════

/// Barrett 约简：给定 512-bit w，返回 w mod p
fn barrett_reduce(w: &U512, p: &U256, mu: &[u64; 5]) -> U256 {
    // q = ⌊(w ≫ 256) · μ ≫ 256⌋
    let w_hi = U256::new(w.words[4], w.words[5], w.words[6], w.words[7]);
    let q = barrett_quotient(&w_hi, mu);

    // r = w - q * p（512-bit 减法）
    let qp = mul_256x256(&q, p);
    let r = sub_512(&w.words, &qp);

    // r < 3p，减至 < p
    let mut ru = U256::new(r[0], r[1], r[2], r[3]);
    let has_hi = r[4] != 0 || r[5] != 0 || r[6] != 0 || r[7] != 0;
    if has_hi || !ru.lt(p) {
        let (sub, _) = U256::sub_words(&ru.words, &p.words);
        ru = U256::new(sub[0], sub[1], sub[2], sub[3]);
    }
    if !ru.lt(p) {
        let (sub, _) = U256::sub_words(&ru.words, &p.words);
        ru = U256::new(sub[0], sub[1], sub[2], sub[3]);
    }
    ru
}

/// q = ⌊w_hi · μ ≫ 256⌋（256 × 257 → 513 bits，取高 256 位）
fn barrett_quotient(w_hi: &U256, mu: &[u64; 5]) -> U256 {
    let mut prod = [0u64; 9];
    for i in 0..4 {
        let mut carry: u128 = 0;
        for j in 0..5 {
            let p = (w_hi.words[i] as u128) * (mu[j] as u128) + (prod[i + j] as u128) + carry;
            prod[i + j] = p as u64;
            carry = p >> 64;
        }
        prod[i + 4] = (prod[i + 4] as u128 + carry) as u64;
    }
    // ⌊prod / 2^256⌋ = prod[4..8]
    U256::new(prod[4], prod[5], prod[6], prod[7])
}

/// 256×256 → 512 宽乘（纯 Rust）
fn mul_256x256(a: &U256, b: &U256) -> [u64; 8] {
    let mut r = [0u64; 8];
    for i in 0..4 {
        let mut carry: u128 = 0;
        for j in 0..4 {
            let prod = (a.words[i] as u128) * (b.words[j] as u128) + (r[i + j] as u128) + carry;
            r[i + j] = prod as u64;
            carry = prod >> 64;
        }
        r[i + 4] = (r[i + 4] as u128 + carry) as u64;
    }
    r
}

/// 512 - 512 减法
fn sub_512(a: &[u64; 8], b: &[u64; 8]) -> [u64; 8] {
    let mut result = [0u64; 8];
    let mut borrow = 0u64;
    for i in 0..8 {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        result[i] = d2;
        borrow = (b1 as u64) | (b2 as u64);
    }
    result
}

// ═══════════════════════════════════════════════════════════════
// x86_64 MULX 加速宽乘
// ═══════════════════════════════════════════════════════════════

#[inline]
#[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
fn has_bmi2() -> bool {
    std::arch::is_x86_feature_detected!("bmi2")
}

/// MULX 加速 256x256 → 512 宽乘 (x86_64 + BMI2)
#[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
#[target_feature(enable = "bmi2")]
unsafe fn mul_wide_mulx_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut result = [0u64; 8];
    let r = result.as_mut_ptr();
    let b_ptr = b.as_ptr();

    std::arch::asm!(
        // i=0: a[0] * b[0..3]
        "mov {a0}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 0({r})",
        "adc %r9, 8({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 8({r})",
        "adc %r9, 16({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 16({r})",
        "adc %r9, 24({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 24({r})",
        "adc %r9, 32({r})",
        "adc $0, 40({r})",

        // i=1: a[1] * b[0..3]
        "mov {a1}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 8({r})",
        "adc %r9, 16({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 16({r})",
        "adc %r9, 24({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 24({r})",
        "adc %r9, 32({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 32({r})",
        "adc %r9, 40({r})",
        "adc $0, 48({r})",

        // i=2: a[2] * b[0..3]
        "mov {a2}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 16({r})",
        "adc %r9, 24({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 24({r})",
        "adc %r9, 32({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 32({r})",
        "adc %r9, 40({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 40({r})",
        "adc %r9, 48({r})",
        "adc $0, 56({r})",

        // i=3: a[3] * b[0..3]
        "mov {a3}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 24({r})",
        "adc %r9, 32({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 32({r})",
        "adc %r9, 40({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 40({r})",
        "adc %r9, 48({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 48({r})",
        "adc %r9, 56({r})",

        a0 = in(reg) a[0],
        a1 = in(reg) a[1],
        a2 = in(reg) a[2],
        a3 = in(reg) a[3],
        b = in(reg) b_ptr,
        r = in(reg) r,
        out("rax") _,
        out("rdx") _,
        out("r9") _,
        options(nostack),
    );

    result
}

// ═══════════════════════════════════════════════════════════════
// 公开 API
// ═══════════════════════════════════════════════════════════════

/// 256x256 → 512 宽乘（平台加速）
pub fn mul_wide_fast(a: &U256, b: &U256) -> [u64; 8] {
    // 智能路由：运行时检测 BMI2 硬件支持，有则走 MULX 加速，无则 fallback 到纯软件实现
    #[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
    {
        if has_bmi2() {
            unsafe {
                return mul_wide_mulx_unchecked(&a.words, &b.words);
            }
        }
    }
    mul_256x256(a, b)
}

/// 快速模乘：(a · b) mod p
///
/// x86_64 + BMI2: MULX 加速宽乘 + Barrett 约简
/// 其他平台: 纯 Rust Barrett 约简
pub fn mul_mod_fast(a: &U256, b: &U256, p: &U256) -> U256 {
    let wide = mul_wide_fast(a, b);
    barrett_reduce(&U512 { words: wide }, p, &MU)
}

/// 快速模平方：(a²) mod p
pub fn sqr_mod_fast(a: &U256, p: &U256) -> U256 {
    mul_mod_fast(a, a, p)
}
