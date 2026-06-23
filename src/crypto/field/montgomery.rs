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

#[inline]
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
fn has_bmi2_adx() -> bool {
    std::arch::is_x86_feature_detected!("bmi2") && std::arch::is_x86_feature_detected!("adx")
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

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline]
#[allow(dead_code)]
unsafe fn add_product_adx(r: &mut [u64; 8], offset: usize, a: u64, b: u64) {
    let mut hi = 0u64;
    let lo = std::arch::x86_64::_mulx_u64(a, b, &mut hi);

    let mut sum = 0u64;
    let mut carry = std::arch::x86_64::_addcarryx_u64(0, r[offset], lo, &mut sum);
    r[offset] = sum;

    carry = std::arch::x86_64::_addcarryx_u64(carry, r[offset + 1], hi, &mut sum);
    r[offset + 1] = sum;

    let mut idx = offset + 2;
    while carry != 0 && idx < 8 {
        carry = std::arch::x86_64::_addcarryx_u64(carry, r[idx], 0, &mut sum);
        r[idx] = sum;
        idx += 1;
    }
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
#[allow(dead_code)]
unsafe fn mul_wide_bmi2_adx_msvc_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut r = [0u64; 8];
    for i in 0..4 {
        for j in 0..4 {
            add_product_adx(&mut r, i + j, a[i], b[j]);
        }
    }
    r
}

/// 手写 Comba 4×4 宽乘：MULX + ADCX/ADOX 双进位链（实验路径）。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
#[allow(dead_code)]
unsafe fn mul_wide_mulx_adx_comba_msvc_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut result = [0u64; 8];
    let r = result.as_mut_ptr();
    let b_ptr = b.as_ptr();

    std::arch::asm!(
        "xor r8d, r8d",
        "xor r9d, r9d",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c0 = a0*b0
        "mov rdx, {a0}",
        "mulx r11, r12, qword ptr [{b} + 0]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 0], r8",
        "mov r8, r9",
        "mov r9, r10",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c1 = carry + a0*b1 + a1*b0
        "mov rdx, {a0}",
        "mulx r11, r12, qword ptr [{b} + 8]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a1}",
        "mulx r11, r12, qword ptr [{b} + 0]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 8], r8",
        "mov r8, r9",
        "mov r9, r10",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c2 = carry + a0*b2 + a1*b1 + a2*b0
        "mov rdx, {a0}",
        "mulx r11, r12, qword ptr [{b} + 16]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a1}",
        "mulx r11, r12, qword ptr [{b} + 8]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a2}",
        "mulx r11, r12, qword ptr [{b} + 0]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 16], r8",
        "mov r8, r9",
        "mov r9, r10",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c3 = carry + a0*b3 + a1*b2 + a2*b1 + a3*b0
        "mov rdx, {a0}",
        "mulx r11, r12, qword ptr [{b} + 24]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a1}",
        "mulx r11, r12, qword ptr [{b} + 16]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a2}",
        "mulx r11, r12, qword ptr [{b} + 8]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a3}",
        "mulx r11, r12, qword ptr [{b} + 0]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 24], r8",
        "mov r8, r9",
        "mov r9, r10",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c4 = carry + a1*b3 + a2*b2 + a3*b1
        "mov rdx, {a1}",
        "mulx r11, r12, qword ptr [{b} + 24]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a2}",
        "mulx r11, r12, qword ptr [{b} + 16]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a3}",
        "mulx r11, r12, qword ptr [{b} + 8]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 32], r8",
        "mov r8, r9",
        "mov r9, r10",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c5 = carry + a2*b3 + a3*b2
        "mov rdx, {a2}",
        "mulx r11, r12, qword ptr [{b} + 24]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov rdx, {a3}",
        "mulx r11, r12, qword ptr [{b} + 16]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 40], r8",
        "mov r8, r9",
        "mov r9, r10",
        "xor r10d, r10d",
        "xor r13d, r13d",

        // c6 = carry + a3*b3
        "mov rdx, {a3}",
        "mulx r11, r12, qword ptr [{b} + 24]",
        "adcx r8, r11",
        "adox r9, r12",
        "adcx r9, r13",
        "adox r10, r13",
        "adcx r10, r13",
        "mov qword ptr [{r} + 48], r8",
        "mov qword ptr [{r} + 56], r9",

        a0 = in(reg) a[0],
        a1 = in(reg) a[1],
        a2 = in(reg) a[2],
        a3 = in(reg) a[3],
        b = in(reg) b_ptr,
        r = in(reg) r,
        out("rax") _,
        out("rdx") _,
        out("r8") _,
        out("r9") _,
        out("r10") _,
        out("r11") _,
        out("r12") _,
        out("r13") _,
        options(nostack),
    );

    result
}

/// MSVC/Windows 下的 Intel-syntax MULX 加速宽乘。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2")]
#[allow(dead_code)]
unsafe fn mul_wide_mulx_msvc_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut result = [0u64; 8];
    let r = result.as_mut_ptr();
    let b_ptr = b.as_ptr();

    std::arch::asm!(
        "mov rdx, {a0}",
        "mulx rax, r9, qword ptr [{b}]",
        "add qword ptr [{r} + 0], rax",
        "adc qword ptr [{r} + 8], r9",
        "mulx rax, r9, qword ptr [{b} + 8]",
        "adc qword ptr [{r} + 8], rax",
        "adc qword ptr [{r} + 16], r9",
        "mulx rax, r9, qword ptr [{b} + 16]",
        "adc qword ptr [{r} + 16], rax",
        "adc qword ptr [{r} + 24], r9",
        "mulx rax, r9, qword ptr [{b} + 24]",
        "adc qword ptr [{r} + 24], rax",
        "adc qword ptr [{r} + 32], r9",
        "adc qword ptr [{r} + 40], 0",

        "mov rdx, {a1}",
        "mulx rax, r9, qword ptr [{b}]",
        "add qword ptr [{r} + 8], rax",
        "adc qword ptr [{r} + 16], r9",
        "mulx rax, r9, qword ptr [{b} + 8]",
        "adc qword ptr [{r} + 16], rax",
        "adc qword ptr [{r} + 24], r9",
        "mulx rax, r9, qword ptr [{b} + 16]",
        "adc qword ptr [{r} + 24], rax",
        "adc qword ptr [{r} + 32], r9",
        "mulx rax, r9, qword ptr [{b} + 24]",
        "adc qword ptr [{r} + 32], rax",
        "adc qword ptr [{r} + 40], r9",
        "adc qword ptr [{r} + 48], 0",

        "mov rdx, {a2}",
        "mulx rax, r9, qword ptr [{b}]",
        "add qword ptr [{r} + 16], rax",
        "adc qword ptr [{r} + 24], r9",
        "mulx rax, r9, qword ptr [{b} + 8]",
        "adc qword ptr [{r} + 24], rax",
        "adc qword ptr [{r} + 32], r9",
        "mulx rax, r9, qword ptr [{b} + 16]",
        "adc qword ptr [{r} + 32], rax",
        "adc qword ptr [{r} + 40], r9",
        "mulx rax, r9, qword ptr [{b} + 24]",
        "adc qword ptr [{r} + 40], rax",
        "adc qword ptr [{r} + 48], r9",
        "adc qword ptr [{r} + 56], 0",

        "mov rdx, {a3}",
        "mulx rax, r9, qword ptr [{b}]",
        "add qword ptr [{r} + 24], rax",
        "adc qword ptr [{r} + 32], r9",
        "mulx rax, r9, qword ptr [{b} + 8]",
        "adc qword ptr [{r} + 32], rax",
        "adc qword ptr [{r} + 40], r9",
        "mulx rax, r9, qword ptr [{b} + 16]",
        "adc qword ptr [{r} + 40], rax",
        "adc qword ptr [{r} + 48], r9",
        "mulx rax, r9, qword ptr [{b} + 24]",
        "adc qword ptr [{r} + 48], rax",
        "adc qword ptr [{r} + 56], r9",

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
// Phase 3A：Montgomery CIOS 独立基线（暂不接入 Fp 默认路径）
// ═══════════════════════════════════════════════════════════════

fn inv_mod_2_64_odd(x: u64) -> u64 {
    let mut inv = 1u64;
    for _ in 0..6 {
        inv = inv.wrapping_mul(2u64.wrapping_sub(x.wrapping_mul(inv)));
    }
    inv
}

fn montgomery_n0_inv(p: &U256) -> u64 {
    inv_mod_2_64_odd(p.words[0]).wrapping_neg()
}

#[inline(always)]
fn add_mul_limb(acc_limb: &mut u64, x: u64, y: u64, carry: u64) -> u64 {
    let acc = (x as u128) * (y as u128) + (*acc_limb as u128) + (carry as u128);
    *acc_limb = acc as u64;
    (acc >> 64) as u64
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
unsafe fn add_mul_limb_mulx_msvc(acc_limb: &mut u64, x: u64, y: u64, carry: u64) -> u64 {
    let old = *acc_limb;
    let sum: u64;
    let new_carry: u64;
    std::arch::asm!(
        "mov rdx, {x}",
        "mulx {sum}, {new_carry}, {y}",
        "xor ecx, ecx",
        "adcx {sum}, {old}",
        "adox {sum}, {carry}",
        "adcx {new_carry}, rcx",
        "adox {new_carry}, rcx",
        x = in(reg) x,
        y = in(reg) y,
        old = in(reg) old,
        carry = in(reg) carry,
        sum = out(reg) sum,
        new_carry = out(reg) new_carry,
        out("rdx") _,
        out("rcx") _,
        options(nostack),
    );

    *acc_limb = sum;
    new_carry
}

#[inline(always)]
fn add_mul_vvw_4_at<const O: usize>(t: &mut [u64; 8], x: &[u64; 4], y: u64) -> u64 {
    let c0 = add_mul_limb(&mut t[O], x[0], y, 0);
    let c1 = add_mul_limb(&mut t[O + 1], x[1], y, c0);
    let c2 = add_mul_limb(&mut t[O + 2], x[2], y, c1);
    add_mul_limb(&mut t[O + 3], x[3], y, c2)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
unsafe fn add_mul_vvw_4_window_mulx_msvc(
    t0: &mut u64,
    t1: &mut u64,
    t2: &mut u64,
    t3: &mut u64,
    x: &[u64; 4],
    y: u64,
) -> u64 {
    let mut w0 = *t0;
    let mut w1 = *t1;
    let mut w2 = *t2;
    let mut w3 = *t3;
    let mut c = 0u64;
    let lo: u64;
    let hi: u64;

    std::arch::asm!(
        "mov rdx, {y}",
        "xor ecx, ecx",

        "mulx {lo}, {hi}, {x0}",
        "adcx {lo}, {w0}",
        "adox {lo}, {c}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w0}, {lo}",
        "mov {c}, {hi}",
        "xor ecx, ecx",

        "mulx {lo}, {hi}, {x1}",
        "adcx {lo}, {w1}",
        "adox {lo}, {c}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w1}, {lo}",
        "mov {c}, {hi}",
        "xor ecx, ecx",

        "mulx {lo}, {hi}, {x2}",
        "adcx {lo}, {w2}",
        "adox {lo}, {c}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w2}, {lo}",
        "mov {c}, {hi}",
        "xor ecx, ecx",

        "mulx {lo}, {hi}, {x3}",
        "adcx {lo}, {w3}",
        "adox {lo}, {c}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w3}, {lo}",
        "mov {c}, {hi}",

        y = in(reg) y,
        x0 = in(reg) x[0],
        x1 = in(reg) x[1],
        x2 = in(reg) x[2],
        x3 = in(reg) x[3],
        w0 = inout(reg) w0,
        w1 = inout(reg) w1,
        w2 = inout(reg) w2,
        w3 = inout(reg) w3,
        c = inout(reg) c,
        lo = out(reg) lo,
        hi = out(reg) hi,
        out("rdx") _,
        out("rcx") _,
        options(nostack),
    );

    *t0 = w0;
    *t1 = w1;
    *t2 = w2;
    *t3 = w3;
    c
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
unsafe fn add_mul_vvw_4_at_mulx_msvc<const O: usize>(
    t: &mut [u64; 8],
    x: &[u64; 4],
    y: u64,
) -> u64 {
    // Phase 3D 汇编第五小步：把原来 4 次单 limb helper 合并为一个 4-limb asm 块。
    // 主要思路是保留 Word-by-Word 的语义，同时减少 Rust 函数边界和寄存器搬移。
    let mut t0 = t[O];
    let mut t1 = t[O + 1];
    let mut t2 = t[O + 2];
    let mut t3 = t[O + 3];
    let c = add_mul_vvw_4_window_mulx_msvc(&mut t0, &mut t1, &mut t2, &mut t3, x, y);
    t[O] = t0;
    t[O + 1] = t1;
    t[O + 2] = t2;
    t[O + 3] = t3;
    c
}

#[inline(always)]
fn montgomery_wbw_round<const I: usize>(
    t: &mut [u64; 8],
    a: &[u64; 4],
    b_limb: u64,
    p: &[u64; 4],
    n0_inv: u64,
    carry: &mut u64,
) {
    let c1 = add_mul_vvw_4_at::<I>(t, a, b_limb);
    let m = t[I].wrapping_mul(n0_inv);
    let c2 = add_mul_vvw_4_at::<I>(t, p, m);
    let (sum, c) = add64_with_carry(c1, c2, *carry);
    t[I + 4] = sum;
    *carry = c;
}

// Phase 3D 注：不能对 #[target_feature] 函数使用 #[inline(always)]（stable Rust E0658）。
// 也不能加 #[inline]——release-no-LTO 下 LLVM 可能不内联，导致 #[target_feature]
// 函数边界处 asm 寄存器约束处理异常（ACCESS_VIOLATION）。改为不加 inline 属性，
// 让它作为独立函数调用。函数调用开销（~3-5 cycles）远小于 4-limb MULX+ADX 工作量。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
unsafe fn montgomery_wbw_round_fused_mulx_msvc(
    t0: &mut u64,
    t1: &mut u64,
    t2: &mut u64,
    t3: &mut u64,
    a: &[u64; 4],
    b_limb: u64,
    p: &[u64; 4],
    n0_inv: u64,
    carry_in: u64,
) -> (u64, u64) {
    // Phase 3D 汇编第十小步：对照 gmsm 的同一 round 数据流，把
    // `a×b[i]`、`m=low(T[i]*n0_inv)`、`m×p` 和 round 末尾 `c1+c2+carry`
    // 都放进一个 asm 块。这样单个 Montgomery REDC round 的核心闭合在 asm 内，
    // 但 4 个 round 之间仍保留 Rust 调度，方便下一步逐轮展开定位。
    let mut w0 = *t0;
    let mut w1 = *t1;
    let mut w2 = *t2;
    let mut w3 = *t3;
    let mut c1 = 0u64;
    let mut c2 = 0u64;
    let lo: u64;
    let hi: u64;
    let m: u64;
    let m_hi: u64;
    let round_sum: u64;
    let cf: u8;
    let of: u8;
    let a_ptr = a.as_ptr();
    let p_ptr = p.as_ptr();

    std::arch::asm!(
        // c1 = addMulVVW(T[i..i+4], a, b_limb)
        "mov rdx, {b_limb}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{a_ptr} + 0]",
        "adcx {lo}, {w0}",
        "adox {lo}, {c1}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w0}, {lo}",
        "mov {c1}, {hi}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{a_ptr} + 8]",
        "adcx {lo}, {w1}",
        "adox {lo}, {c1}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w1}, {lo}",
        "mov {c1}, {hi}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{a_ptr} + 16]",
        "adcx {lo}, {w2}",
        "adox {lo}, {c1}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w2}, {lo}",
        "mov {c1}, {hi}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{a_ptr} + 24]",
        "adcx {lo}, {w3}",
        "adox {lo}, {c1}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w3}, {lo}",
        "mov {c1}, {hi}",

        // m = low(T[i] * n0_inv)
        "mov rdx, {w0}",
        "mulx {m}, {m_hi}, {n0_inv}",

        // c2 = addMulVVW(T[i..i+4], p, m)
        "mov rdx, {m}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{p_ptr} + 0]",
        "adcx {lo}, {w0}",
        "adox {lo}, {c2}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w0}, {lo}",
        "mov {c2}, {hi}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{p_ptr} + 8]",
        "adcx {lo}, {w1}",
        "adox {lo}, {c2}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w1}, {lo}",
        "mov {c2}, {hi}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{p_ptr} + 16]",
        "adcx {lo}, {w2}",
        "adox {lo}, {c2}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w2}, {lo}",
        "mov {c2}, {hi}",
        "xor ecx, ecx",
        "mulx {lo}, {hi}, qword ptr [{p_ptr} + 24]",
        "adcx {lo}, {w3}",
        "adox {lo}, {c2}",
        "adcx {hi}, rcx",
        "adox {hi}, rcx",
        "mov {w3}, {lo}",
        "mov {c2}, {hi}",

        // T[4+i], carry = c1 + c2 + carry_in
        "xor ecx, ecx",
        "mov {round_sum}, {c1}",
        "adcx {round_sum}, {c2}",
        "adox {round_sum}, {carry_in}",
        "setc {cf}",
        "seto {of}",

        b_limb = in(reg) b_limb,
        n0_inv = in(reg) n0_inv,
        carry_in = in(reg) carry_in,
        a_ptr = in(reg) a_ptr,
        p_ptr = in(reg) p_ptr,
        w0 = inout(reg) w0,
        w1 = inout(reg) w1,
        w2 = inout(reg) w2,
        w3 = inout(reg) w3,
        c1 = inout(reg) c1,
        c2 = inout(reg) c2,
        // Phase 3D 踩坑修复：lo/hi/m/m_hi/round_sum 必须用 out(reg) 而非 lateout(reg)。
        // lateout 允许编译器把它们与 in(reg) 输入（如 a_ptr）重叠到同一物理寄存器。
        // 但 lo/hi 从第一条 mulx 就开始写入，远早于 a_ptr 被消费完——
        // 如果 lo 和 a_ptr 共用 rax，第一条 mulx 输出会覆盖 a_ptr，
        // 后续 [{a_ptr}+8] 读到垃圾地址 → ACCESS_VIOLATION (0xC0000005)。
        // out(reg) 禁止与任何 in/inout 操作数重叠，彻底消除该隐患。
        // cf/of 同理改为 out(reg_byte)，防止 setc/seto 的字节写入破坏
        // 与其他操作数共享的完整寄存器。
        lo = out(reg) lo,
        hi = out(reg) hi,
        m = out(reg) m,
        m_hi = out(reg) m_hi,
        round_sum = out(reg) round_sum,
        cf = out(reg_byte) cf,
        of = out(reg_byte) of,
        out("rdx") _,
        out("rcx") _,
        options(nostack),
    );

    *t0 = w0;
    *t1 = w1;
    *t2 = w2;
    *t3 = w3;
    (round_sum, (cf | of) as u64)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
unsafe fn montgomery_wbw_round_mulx_msvc<const I: usize>(
    t: &mut [u64; 8],
    a: &[u64; 4],
    b_limb: u64,
    p: &[u64; 4],
    n0_inv: u64,
    carry: &mut u64,
) {
    // Phase 3D 汇编第八小步：每轮先把 T[i..i+4] 保持在局部变量里，
    // 连续完成 a×b[i]、m=low(T[i]*n0_inv)、m×p 后再写回。
    // 这对应 gmsm generic 里同一个 `T[i:4+i]` 窗口连续做两次 addMulVVW，
    // 是整轮融合前的安全前置步。
    let mut t0 = t[I];
    let mut t1 = t[I + 1];
    let mut t2 = t[I + 2];
    let mut t3 = t[I + 3];
    let (sum, c) = montgomery_wbw_round_fused_mulx_msvc(
        &mut t0, &mut t1, &mut t2, &mut t3, a, b_limb, p, n0_inv, *carry,
    );
    t[I] = t0;
    t[I + 1] = t1;
    t[I + 2] = t2;
    t[I + 3] = t3;
    t[I + 4] = sum;
    *carry = c;
}

fn add64_with_carry(a: u64, b: u64, carry: u64) -> (u64, u64) {
    let (s1, c1) = a.overflowing_add(b);
    let (s2, c2) = s1.overflowing_add(carry);
    (s2, (c1 as u64) | (c2 as u64))
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2")]
unsafe fn mul_low_mulx_msvc(a: u64, b: u64) -> u64 {
    let lo: u64;
    let hi: u64;
    std::arch::asm!(
        "mov rdx, {a}",
        "mulx {lo}, {hi}, {b}",
        a = in(reg) a,
        b = in(reg) b,
        lo = out(reg) lo,
        hi = out(reg) hi,
        out("rdx") _,
        options(nostack),
    );
    lo
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "adx")]
unsafe fn add64_with_carry_adx_msvc(a: u64, b: u64, carry: u64) -> (u64, u64) {
    let sum: u64;
    let cf: u8;
    let of: u8;
    std::arch::asm!(
        "xor ecx, ecx",
        "mov {sum}, {a}",
        "adcx {sum}, {b}",
        "adox {sum}, {carry}",
        "setc {cf}",
        "seto {of}",
        a = in(reg) a,
        b = in(reg) b,
        carry = in(reg) carry,
        sum = out(reg) sum,
        cf = out(reg_byte) cf,
        of = out(reg_byte) of,
        out("rcx") _,
        options(nostack),
    );
    (sum, (cf | of) as u64)
}

fn subtract_p_with_head(x: [u64; 4], head: u64, p: &U256) -> U256 {
    let mut diff = [0u64; 4];
    let mut borrow = 0u64;
    for i in 0..4 {
        let (d1, b1) = x[i].overflowing_sub(p.words[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        diff[i] = d2;
        borrow = (b1 as u64) | (b2 as u64);
    }

    // 如果没有高位 head 且 x < p，则保留 x；否则选择 x-p。
    // 踩坑记录：REDC 输出可能携带 1-bit head。此时即使低 256 位小于 p，
    // 真实值也是 head·2^256 + x，必须减 p。gmsm 的 gfpCarry 用 `borrow &^ head`
    // 做同样判断，这里保持一致，避免边界值在 Fp6/Fp12 中间态才暴露错误。
    if (borrow & !head) != 0 {
        U256::new(x[0], x[1], x[2], x[3])
    } else {
        U256::new(diff[0], diff[1], diff[2], diff[3])
    }
}

fn montgomery_r_mod_p(p: &U256) -> U256 {
    U256::ZERO.sub_mod256(p)
}

fn montgomery_r2_mod_p(p: &U256) -> U256 {
    let r = montgomery_r_mod_p(p);
    r.mul_mod(&r, p)
}

fn reduce_5_limbs_once(t: &mut [u64; 5], p: &U256) -> bool {
    let mut borrow = 0u64;
    for (i, word) in t.iter_mut().take(4).enumerate() {
        let (d1, b1) = word.overflowing_sub(p.words[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        *word = d2;
        borrow = (b1 as u64) | (b2 as u64);
    }
    let (hi, b1) = t[4].overflowing_sub(borrow);
    t[4] = hi;
    !b1
}

#[allow(dead_code)]
fn reduce_5_limbs_to_u256(mut t: [u64; 5], p: &U256) -> U256 {
    for _ in 0..4 {
        let low = U256::new(t[0], t[1], t[2], t[3]);
        if t[4] == 0 && low.lt(p) {
            return low;
        }

        let mut candidate = t;
        if reduce_5_limbs_once(&mut candidate, p) {
            t = candidate;
        } else {
            return low;
        }
    }

    U256::new(t[0], t[1], t[2], t[3])
}

/// Montgomery CIOS 乘法：返回 a·b·R⁻¹ mod p。
///
/// 输入 `a` 和 `b` 应已在 Montgomery 域内；该函数作为 Phase 3A 独立基线，
/// 暂不替换 `Fp::mul()` 默认路径。
///
/// 踩坑记录：Montgomery 域值和普通域值长得都是 `U256`，但语义完全不同。
/// 如果把普通域 `x` 直接传给本函数，会得到 `x·y·R⁻¹` 而不是 `x·y`。
/// 所以 Phase 3 先提供独立 API + FpMont/Fp2Mont 试验类型，等 Fp2/Fp6/Fp12
/// 全链路验证后，再考虑替换主 `Fp` 热路径。
#[inline]
fn montgomery_mul_cios_unrolled_rust(a: &U256, b: &U256, p: &U256) -> U256 {
    // Phase 3D：借鉴 gmsm internal/sm9/bn256 的 Word-by-Word Montgomery。
    //
    // 主要思路：不要先完整算 512-bit 再另做约简，而是在每一轮 a×b[i] 后，
    // 立刻取当前低 limb `T[i]` 计算 `m = T[i]·n0' mod 2^64`，再加上 `m·p`，
    // 使该低 limb 变成 0。窗口随后右移一 limb。4 轮后，高 4 limb 即为
    // a·b·R⁻¹ mod p 的候选值。
    //
    // 踩坑记录：我们前期手写 Comba 只优化 256×256 宽乘，收益被 Barrett 约简吞掉；
    // gmsm 快在“乘法+约简交织”。这里已经从循环版推进到固定 4-limb 无循环展开版，
    // 让 LLVM 更容易内联/消除边界检查；等这个版本继续通过 Fp/Fp2/Fp6/Fp12 后，
    // 再把同一数据流翻译为 MULX/ADCX/ADOX 汇编。
    let n0_inv = montgomery_n0_inv(p);
    let mut t = [0u64; 8];
    let mut carry = 0u64;

    montgomery_wbw_round::<0>(&mut t, &a.words, b.words[0], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round::<1>(&mut t, &a.words, b.words[1], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round::<2>(&mut t, &a.words, b.words[2], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round::<3>(&mut t, &a.words, b.words[3], &p.words, n0_inv, &mut carry);

    subtract_p_with_head([t[4], t[5], t[6], t[7]], carry, p)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
#[allow(dead_code)]
unsafe fn montgomery_mul_cios_msvc_asm_unchecked(a: &U256, b: &U256, p: &U256) -> U256 {
    // Phase 3D 汇编第十一步（修订）：当前入口已经是显式 4-round 调用链，
    // 每个 round 内部都把 `a×b[i] + m×p + c1+c2+carry` fused 到 asm 块。
    // fused round 和 wrapper 不加 inline 属性——`#[inline(always)]` 在 stable
    // Rust 上与 `#[target_feature]` 冲突（E0658），而 `#[inline]` 在 release-no-LTO
    // 下不内联会导致 asm ACCESS_VIOLATION（见 commit 注释）。
    // 下一步再评估是否需要把 4 个 round 彻底合并成一个超大 asm 块。
    //
    // 踩坑记录：不能像前期 Comba 那样只优化宽乘；这里仍保持 Word-by-Word
    // “a×b[i] + m×p 消低 limb”的完整数据流，确保测试能覆盖 REDC 语义。
    let n0_inv = montgomery_n0_inv(p);
    let mut t = [0u64; 8];
    let mut carry = 0u64;

    montgomery_wbw_round_mulx_msvc::<0>(&mut t, &a.words, b.words[0], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_mulx_msvc::<1>(&mut t, &a.words, b.words[1], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_mulx_msvc::<2>(&mut t, &a.words, b.words[2], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_mulx_msvc::<3>(&mut t, &a.words, b.words[3], &p.words, n0_inv, &mut carry);

    subtract_p_with_head([t[4], t[5], t[6], t[7]], carry, p)
}

/// Phase 3D 汇编实验路由：有 BMI2+ADX 时后续可走 MSVC 汇编，否则回退 Rust 展开版。
///
/// 该函数不替换默认 `Fp::mul()` 热路径，只用于 benchmark 和后续接入复评。
pub fn montgomery_mul_cios_asm_experiment(a: &U256, b: &U256, p: &U256) -> U256 {
    // Phase 3D 汇编实验路由：有 BMI2+ADX 时走 MSVC inline asm，否则回退 Rust 展开版。
    // 崩溃已修复：根因是 asm 约束中 lo/hi/m 等临时变量用了 lateout(reg)，
    // 允许编译器把它们与 in(reg) 的 a_ptr/p_ptr 重叠到同一物理寄存器，
    // 导致中途 mulx 输出覆盖指针 → ACCESS_VIOLATION。
    // 修复：全部改为 out(reg)/out(reg_byte)，禁止与任何输入重叠。
    #[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
    {
        if has_bmi2_adx() {
            unsafe {
                return montgomery_mul_cios_msvc_asm_unchecked(a, b, p);
            }
        }
    }

    montgomery_mul_cios_unrolled_rust(a, b, p)
}

pub fn montgomery_mul_cios(a: &U256, b: &U256, p: &U256) -> U256 {
    montgomery_mul_cios_unrolled_rust(a, b, p)
}

/// 转入 Montgomery 域：x → xR mod p。
pub fn to_montgomery(x: &U256, p: &U256) -> U256 {
    let r2 = montgomery_r2_mod_p(p);
    montgomery_mul_cios(x, &r2, p)
}

/// 转出 Montgomery 域：xR → x mod p。
pub fn from_montgomery(x: &U256, p: &U256) -> U256 {
    montgomery_mul_cios(x, &U256::ONE, p)
}

/// Montgomery 域平方：a²R⁻¹ mod p。
pub fn montgomery_sqr_cios(a: &U256, p: &U256) -> U256 {
    montgomery_mul_cios(a, a, p)
}

/// Phase 3B 试验类型：Montgomery 域 Fp。
///
/// `v` 始终保存 `xR mod p`。该类型暂不接入主 `Fp` 路径，
/// 只用于验证 Montgomery 表示在 Fp 层的完整语义。
///
/// 主要思路：先把域表示边界显式化，所有出入口都通过 `new()` / `to_u256()`。
/// 这样后续迁移 Fp2/Fp6/Fp12 时，测试能立刻发现“普通域和 Montgomery 域混用”的问题。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FpMont {
    v: U256,
    p: U256,
}

impl FpMont {
    pub fn new(x: U256, p: U256) -> Self {
        Self {
            v: to_montgomery(&x, &p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(U256::ZERO, p)
    }

    pub fn one(p: U256) -> Self {
        Self::new(U256::ONE, p)
    }

    pub fn from_montgomery_raw(v: U256, p: U256) -> Self {
        Self { v, p }
    }

    pub fn to_u256(&self) -> U256 {
        from_montgomery(&self.v, &self.p)
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            v: self.v.add_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            v: self.v.sub_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            v: U256::ZERO.sub_mod(&self.v, &self.p),
            p: self.p,
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        Self {
            v: montgomery_mul_cios(&self.v, &other.v, &self.p),
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        Self {
            v: montgomery_sqr_cios(&self.v, &self.p),
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        Self::new(self.to_u256().inv_mod(&self.p), self.p)
    }
}

/// Phase 3B 试验类型：Montgomery 域 Fp2，元素为 a + b·u，u² = -2。
///
/// 踩坑记录：SM9 这里的二次扩域不是常见的 `i²=-1`，而是 `u²=-2`。
/// 之前 Fp6/Fp12 曾因扩域规约因子漏乘导致配对双线性失败，所以 Fp2Mont
/// 必须逐项对照现有 Fp2 的 `mul/sqr/mul_by_i/conj` 语义，不能只测加减法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp2Mont {
    a: FpMont,
    b: FpMont,
    p: U256,
}

impl Fp2Mont {
    pub fn new(a: U256, b: U256, p: U256) -> Self {
        Self {
            a: FpMont::new(a, p),
            b: FpMont::new(b, p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(U256::ZERO, U256::ZERO, p)
    }

    pub fn one(p: U256) -> Self {
        Self::new(U256::ONE, U256::ZERO, p)
    }

    pub fn to_u256_pair(&self) -> (U256, U256) {
        (self.a.to_u256(), self.b.to_u256())
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
            p: self.p,
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        Self {
            a: ac.sub(&bd.mul(&two)),
            b: ad.add(&bc),
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let ab = self.a.mul(&self.b);
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        Self {
            a: a2.sub(&b2.mul(&two)),
            b: ab.add(&ab),
            p: self.p,
        }
    }

    pub fn mul_by_i(&self) -> Self {
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        Self {
            a: self.b.neg().mul(&two),
            b: self.a,
            p: self.p,
        }
    }

    pub fn conj(&self) -> Self {
        Self {
            a: self.a,
            b: self.b.neg(),
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        let norm = self.a.sqr().add(&self.b.sqr().mul(&two));
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
            p: self.p,
        }
    }
}

/// Phase 3B 试验类型：Montgomery 域 Fp6，元素为 a + b·v + c·v²，v³ = u。
///
/// 踩坑记录：Fp6 的规约不是 `v³=1`，而是 `v³=u`，其中 u 是 Fp2 的虚部基元。
/// 之前 Fp6::inv 漏掉范数里的 `·u` 规约，直接导致 Fp12::inv 和配对双线性失败。
/// 所以这里即使只是试验类型，也必须实现并测试 `inv()`，不能只验证乘法/平方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp6Mont {
    pub a: Fp2Mont,
    pub b: Fp2Mont,
    pub c: Fp2Mont,
    p: U256,
}

impl Fp6Mont {
    pub fn new(a: (U256, U256), b: (U256, U256), c: (U256, U256), p: U256) -> Self {
        Self {
            a: Fp2Mont::new(a.0, a.1, p),
            b: Fp2Mont::new(b.0, b.1, p),
            c: Fp2Mont::new(c.0, c.1, p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            p,
        )
    }

    pub fn one(p: U256) -> Self {
        Self::new(
            (U256::ONE, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            p,
        )
    }

    pub fn to_u256_triple(&self) -> ((U256, U256), (U256, U256), (U256, U256)) {
        (
            self.a.to_u256_pair(),
            self.b.to_u256_pair(),
            self.c.to_u256_pair(),
        )
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
            c: self.c.add(&other.c),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
            c: self.c.sub(&other.c),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
            c: self.c.neg(),
            p: self.p,
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        let aa = self.a.mul(&other.a);
        let bb = self.b.mul(&other.b);
        let cc = self.c.mul(&other.c);
        let t0 = self.a.mul(&other.b).add(&self.b.mul(&other.a));
        let t1 = self.a.mul(&other.c).add(&self.c.mul(&other.a)).add(&bb);
        let t2 = self.b.mul(&other.c).add(&self.c.mul(&other.b));
        Self {
            a: aa.add(&t2.mul_by_i()),
            b: t0.add(&cc.mul_by_i()),
            c: t1,
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let s0 = self.a.mul(&self.a);
        let s1 = self.a.mul(&self.b).add(&self.a.mul(&self.b));
        let s2 = self.a.sub(&self.b).add(&self.c).sqr();
        let bc = self.b.mul(&self.c);
        let s3 = bc.add(&bc);
        let s4 = self.c.sqr();
        Self {
            a: s0.add(&s3.mul_by_i()),
            b: s1.add(&s4.mul_by_i()),
            c: s1.add(&s2).add(&s3).sub(&s0).sub(&s4),
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        let t0 = self.a.sqr().sub(&self.b.mul(&self.c).mul_by_i());
        let t1 = self.c.sqr().mul_by_i().sub(&self.a.mul(&self.b));
        let t2 = self.b.sqr().sub(&self.a.mul(&self.c));
        let bt2_plus_ct1 = self.b.mul(&t2).add(&self.c.mul(&t1));
        let t = self.a.mul(&t0).add(&bt2_plus_ct1.mul_by_i());
        let t_inv = t.inv();
        Self {
            a: t0.mul(&t_inv),
            b: t1.mul(&t_inv),
            c: t2.mul(&t_inv),
            p: self.p,
        }
    }

    pub fn mul_by_v(&self) -> Self {
        Self {
            a: self.c.mul_by_i(),
            b: self.a,
            c: self.b,
            p: self.p,
        }
    }
}

/// Phase 3B 试验类型：Montgomery 域 Fp12，元素为 a + b·w，w² = v。
///
/// 踩坑记录：Fp12 的二次扩张不是 `w²=-1`，而是 `w²=v`。
/// 因此 `bd·w²` / `b²·w²` 需要在 Fp6 中执行 `·v`，槽位变换为
/// `(x,y,z)·v = (z·u, x, y)`。这条链路同时依赖 Fp2 的 `u²=-2` 和
/// Fp6 的 `v³=u`，是配对/Frobenius/final exponentiation 的核心风险点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12Mont {
    pub a: Fp6Mont,
    pub b: Fp6Mont,
    p: U256,
}

impl Fp12Mont {
    pub fn new(
        a: ((U256, U256), (U256, U256), (U256, U256)),
        b: ((U256, U256), (U256, U256), (U256, U256)),
        p: U256,
    ) -> Self {
        Self {
            a: Fp6Mont::new(a.0, a.1, a.2, p),
            b: Fp6Mont::new(b.0, b.1, b.2, p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(
            (
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            (
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            p,
        )
    }

    pub fn one(p: U256) -> Self {
        Self::new(
            (
                (U256::ONE, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            (
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            p,
        )
    }

    pub fn to_u256_pair(
        &self,
    ) -> (
        ((U256, U256), (U256, U256), (U256, U256)),
        ((U256, U256), (U256, U256), (U256, U256)),
    ) {
        (self.a.to_u256_triple(), self.b.to_u256_triple())
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
            p: self.p,
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let t = self.a.add(&self.b);
        let t2 = other.a.add(&other.b);
        let ad_bc = t.mul(&t2).sub(&ac).sub(&bd);
        Self {
            a: ac.add(&bd.mul_by_v()),
            b: ad_bc,
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let s1 = self.a.mul(&self.b).add(&self.a.mul(&self.b));
        let s2 = self.b.sqr();
        Self {
            a: s0.add(&s2.mul_by_v()),
            b: s1,
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        let norm = a2.sub(&b2.mul_by_v());
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
            p: self.p,
        }
    }

    pub fn conj(&self) -> Self {
        Self {
            a: self.a,
            b: self.b.neg(),
            p: self.p,
        }
    }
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
    // 踩坑记录：MSVC 的 MULX/ADCX/ADOX Comba 实验路径已验证正确，
    // 但当前 4×4 宽乘规模太小，手写版没有形成长距离双 carry chain，
    // 还引入了额外 flag 依赖和寄存器搬移，benchmark 慢于 LLVM 生成的纯 Rust/u128 路径。
    // 按 plan20 决策：默认热路径先保持稳定 Barrett，Phase 3 CIOS 稳定后再做汇编优化。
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

#[cfg(test)]
mod tests {
    use super::*;

    fn u256(w0: u64, w1: u64, w2: u64, w3: u64) -> U256 {
        U256::new(w0, w1, w2, w3)
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
    fn msvc_mulx_adx_comba_matches_reference() {
        if !std::arch::is_x86_feature_detected!("bmi2")
            || !std::arch::is_x86_feature_detected!("adx")
        {
            return;
        }

        let cases = [
            (u256(0, 0, 0, 0), u256(0, 0, 0, 0)),
            (u256(1, 0, 0, 0), u256(u64::MAX, 0, 0, 0)),
            (
                u256(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
                u256(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
            ),
            (
                u256(
                    0x0123_4567_89AB_CDEF,
                    0xFEDC_BA98_7654_3210,
                    0x0F0F_F0F0_AAAA_5555,
                    0xDEAD_BEEF_CAFE_BABE,
                ),
                u256(
                    0x1111_2222_3333_4444,
                    0x5555_6666_7777_8888,
                    0x9999_AAAA_BBBB_CCCC,
                    0xDDDD_EEEE_FFFF_0001,
                ),
            ),
        ];

        for (a, b) in cases {
            let got = unsafe { mul_wide_mulx_adx_comba_msvc_unchecked(&a.words, &b.words) };
            let expected = a.mul_wide(&b).words;
            assert_eq!(got, expected);
        }

        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..256 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let a = u256(
                x,
                x.rotate_left(17) ^ 0xA5A5_A5A5_A5A5_A5A5,
                x.rotate_left(31) ^ 0x3C3C_3C3C_3C3C_3C3C,
                x.rotate_left(47) ^ 0xF0F0_F0F0_F0F0_F0F0,
            );
            x = x.wrapping_mul(2862933555777941757).wrapping_add(3037000493);
            let b = u256(
                x ^ 0xFFFF_0000_FFFF_0000,
                x.rotate_left(13),
                x.rotate_left(29),
                x.rotate_left(43),
            );
            let got = unsafe { mul_wide_mulx_adx_comba_msvc_unchecked(&a.words, &b.words) };
            let expected = a.mul_wide(&b).words;
            assert_eq!(got, expected);
        }
    }
}
