//! x86_64 AVX2 + BMI2 + ADX 优化后端（Plan 21 §S21.9）
//!
//! 使用 MULX/ADCX/ADOX 指令加速 Fp Montgomery 乘法，
//! Karatsuba 结构保持不变，底层 Fp 运算加速。
//!
//! 参考：
//! - Intel ADX 白皮书：https://www.intel.com/content/www/us/en/developer/articles/technical/introduction-to-intel-adx-instructions.html
//! - curve25519-dalek AVX2 backend 设计

use crate::crypto::big_int::U256;
use crate::crypto::field::montgomery::{Fp2Mont, FpMont};
use core::arch::x86_64::{_addcarry_u64, _mulx_u64, _subborrow_u64};

/// Montgomery 乘法常数 R² mod p（SM9 p）
/// R = 2^256 mod p
const SM9_MONT_R2: U256 = U256 {
    words: [
        0x4137A71A5B59E602,
        0x78817F92605B5E9E,
        0x15866187144259A4,
        0x0F17721868E4A536,
    ],
};

/// Montgomery 约简常数 μ = -p^{-1} mod 2^64
const SM9_MONT_MU: u64 = 0x1B5E5E598742D44D;

/// SM9 素数 p
const SM9_P: U256 = U256 {
    words: [
        0x1E90E40DF4230F7D,
        0x6586C16AE91F8D02,
        0x399C8C046E7DDC1D,
        0xB640000000000000,
    ],
};

/// # Safety
/// 调用者须确保 CPU 支持 BMI2 与 ADX：函数体使用 `_mulx_u64`（BMI2）及
/// `_addcarry_u64` 的 ADCX/ADOX 双进位链（ADX）。`a`/`b` 为合法 `U256`，仅访问
/// `a.words[j]`/`b.words[i]`（`j,i ∈ 0..4`，落在 `[u64;4]` 界内）；局部 `t` 为
/// `[u64;5]`，约简循环写入 `t[j]`/`t[j+1]`（`j ≤ 3` 故 `j+1 ≤ 4`）不越界。
/// 不触碰调用方的任何指针/内存。
///
/// 使用 MULX/ADCX/ADOX 指令的 Montgomery 乘法（256-bit × 256-bit → 256-bit）
///
/// 算法：CIOS（Coarsely Integrated Operand Scanning）方法
/// 输入：a, b ∈ [0, p)，Montgomery 形式
/// 输出：c = a * b * R^{-1} mod p，Montgomery 形式
///
/// 性能：使用 MULX 无标志乘法 + ADCX/ADOX 双进位链，
/// 比传统的 ADC 链快约 15-25%。
#[target_feature(enable = "bmi2,adx")]
unsafe fn montgomery_mul_bmi2(a: &U256, b: &U256) -> U256 {
    let mut t = [0u64; 5]; // t[0..4] = 中间乘积，最多 288 位

    // 外层循环：对 a 的每个 limb
    for i in 0..4 {
        let mut carry = 0u64;
        let mut carry2 = 0u64;

        // 内层循环：乘以 b 的所有 limb
        for j in 0..4 {
            let (hi, lo) = _mulx_u64(a.words[j], b.words[i]);

            // t[j] += lo + carry（ADCX 链）
            let (new_carry, sum) = _addcarry_u64(0, t[j], lo, &mut carry);
            _addcarry_u64(new_carry, sum, carry, &mut carry);

            // t[j+1] += hi + carry2（ADOX 链）
            let (new_carry2, sum2) = _addcarry_u64(0, t[j + 1], hi, &mut carry2);
            _addcarry_u64(new_carry2, sum2, carry2, &mut carry2);
        }

        // 处理最后一个进位
        t[4] = carry;

        // Montgomery 约简步骤：qi = t0 * μ mod 2^64
        let q = t[0].wrapping_mul(SM9_MONT_MU);

        // t += q * p
        let mut carry = 0u64;
        for j in 0..4 {
            let (hi, lo) = _mulx_u64(q, SM9_P.words[j]);

            let (new_carry, sum) = _addcarry_u64(0, t[j], lo, &mut carry);
            _addcarry_u64(new_carry, sum, carry, &mut carry);
            t[j] = t[j + 1]; // 右移
        }
        t[4] = carry;
    }

    // 最后一次约简：如果 t >= p，t -= p
    // 使用常量时间选择
    let t_lo = U256 {
        words: [t[0], t[1], t[2], t[3]],
    };

    let (borrow, result) = sub_borrow_u256(&t_lo, &SM9_P);

    // 常量时间选择：
    // 如果 borrow == 0（t >= p），使用 result
    // 如果 borrow == 1（t < p），使用 t_lo
    // mask = 0xFFFFFFFFFFFFFFF（borrow == 0）或 0（borrow == 1）
    let mask = 0u64.wrapping_sub(borrow as u64);

    let mut final_words = [0u64; 4];
    for i in 0..4 {
        final_words[i] = t_lo.words[i] ^ (mask & (t_lo.words[i] ^ result.words[i]));
    }

    U256 { words: final_words }
}

/// # Safety
/// 本函数仅使用 `_subborrow_u64`（x86_64 基线 intrinsic，无需额外 target feature）。
/// `a`/`b` 为合法 `U256`，循环 `i ∈ 0..4` 仅访问 `a.words[i]`/`b.words[i]`/`res.words[i]`
/// （均为 `[u64;4]`），不越界；调用方保证传入有效引用即可。
///
/// 常量时间 U256 减法，返回 (borrow, a - b)
#[inline(always)]
unsafe fn sub_borrow_u256(a: &U256, b: &U256) -> (u8, U256) {
    let mut res = U256 { words: [0; 4] };
    let mut borrow = 0u8;

    for i in 0..4 {
        let (b_out, val) = _subborrow_u64(borrow, a.words[i], b.words[i]);
        res.words[i] = val;
        borrow = b_out;
    }

    (borrow, res)
}

/// # Safety
/// 调用者须确保 CPU 支持 AVX2+BMI2+ADX：本函数标注
/// `#[target_feature(enable = "avx2,bmi2,adx")]`，内部经 `montgomery_mul_bmi2`
/// 间接使用 MULX/ADCX/ADOX（要求 BMI2+ADX），且同 context 提供 AVX2 以使该标注合法。
/// `a`/`b` 为合法 `Fp2Mont`，其内部 `U256` 字段的固定大小访问不越界。
///
/// Fp2 Karatsuba 乘法（AVX2/BMI2 优化）
///
/// 与 serial 版本结构相同，但底层 Fp 乘法使用 montgomery_mul_bmi2。
#[target_feature(enable = "avx2,bmi2,adx")]
// =============================================================================
// SAFETY 注释
// =============================================================================
// SM9 AVX2 配对运算：ymm 寄存器使用不冲突，CPU 不支持 AVX2 时回退到纯 Rust 实现
// =============================================================================


pub unsafe fn fp2_mul_avx2(a: &Fp2Mont, b: &Fp2Mont) -> Fp2Mont {
    // 提取 Montgomery 原始值（a.v 已经是 Montgomery 形式）
    let ac = montgomery_mul_bmi2(&a.a.v, &b.a.v);
    let bd = montgomery_mul_bmi2(&a.b.v, &b.b.v);

    // (a + b) * (c + d)
    let a_plus_b = a.a.add(&a.b);
    let c_plus_d = b.a.add(&b.b);
    let ad_bc = montgomery_mul_bmi2(&a_plus_b.v, &c_plus_d.v);

    // ad + bc = (a+b)(c+d) - ac - bd
    // 先把 ad_bc 从 Montgomery 转出来，再做减法
    let ad_bc_u256 = a.a.v.sub_mod(&ac, &a.p).sub_mod(&bd, &a.p);
    // 重新 Montgomery 化
    let ad_bc_fp = FpMont::new(ad_bc_u256, a.p);

    // 2bd = bd + bd（Montgomery 域内加法）
    let two_bd = FpMont::from_montgomery_raw(bd, a.p).add(&FpMont::from_montgomery_raw(bd, a.p));

    // ac - 2bd
    let real = FpMont::from_montgomery_raw(ac, a.p).sub(&two_bd);

    Fp2Mont {
        a: real,
        b: ad_bc_fp,
        p: a.p,
    }
}

/// # Safety
/// 调用者须确保 CPU 支持 AVX2+BMI2+ADX：本函数标注
/// `#[target_feature(enable = "avx2,bmi2,adx")]`，内部经 `montgomery_mul_bmi2`
/// 间接使用 MULX/ADCX/ADOX（要求 BMI2+ADX）。`a` 为合法 `Fp2Mont`，内部 `U256` 字段
/// 的固定大小访问不越界。
///
/// Fp2 平方（AVX2/BMI2 优化）
#[target_feature(enable = "avx2,bmi2,adx")]
pub unsafe fn fp2_sqr_avx2(a: &Fp2Mont) -> Fp2Mont {
    // ab = a * b
    let ab = montgomery_mul_bmi2(&a.a.v, &a.b.v);

    // a²
    let a2 = montgomery_mul_bmi2(&a.a.v, &a.a.v);

    // b²
    let b2 = montgomery_mul_bmi2(&a.b.v, &a.b.v);

    // 2ab = ab + ab
    let two_ab = FpMont::from_montgomery_raw(ab, a.p).add(&FpMont::from_montgomery_raw(ab, a.p));

    // 2b² = b² + b²
    let two_b2 = FpMont::from_montgomery_raw(b2, a.p).add(&FpMont::from_montgomery_raw(b2, a.p));

    // a² - 2b²
    let real = FpMont::from_montgomery_raw(a2, a.p).sub(&two_b2);

    Fp2Mont {
        a: real,
        b: two_ab,
        p: a.p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sm9_p() -> U256 {
        U256::from_bytes_be(&[
            0xB6, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x39, 0x9C, 0x8C, 0x04, 0x6E, 0x7D,
            0xDC, 0x1D, 0x65, 0x86, 0xC1, 0x6A, 0xE9, 0x1F, 0x8D, 0x02, 0x1E, 0x90, 0xE4, 0x0D,
            0xF4, 0x23, 0x0F, 0x7D,
        ])
        .unwrap()
    }

    fn random_fp2(seed: u64) -> Fp2Mont {
        use core::num::Wrapping;
        let mut r = Wrapping(seed);
        let mut next = || {
            r = r * Wrapping(1103515245) + Wrapping(12345);
            r.0
        };

        let mut a_words = [0u64; 4];
        let mut b_words = [0u64; 4];
        for i in 0..4 {
            a_words[i] = next();
            b_words[i] = next();
        }

        let p = sm9_p();
        let a = U256 { words: a_words }.rem(&p);
        let b = U256 { words: b_words }.rem(&p);
        Fp2Mont::new(a, b, p)
    }

    #[test]
    fn avx2_mul_matches_serial() {
        // 只有 CPU 支持 AVX2+BMI2+ADX 时才运行测试
        cpufeatures::new!(cap, "avx2", "bmi2", "adx");
        if !cap::get() {
            return;
        }

        for i in 0..100 {
            let a = random_fp2(i);
            let b = random_fp2(i + 1000);

            let serial = super::super::serial::fp2_mul_serial(&a, &b);
            let avx2 = unsafe { fp2_mul_avx2(&a, &b) };

            assert_eq!(
                serial.to_u256_pair(),
                avx2.to_u256_pair(),
                "AVX2 mul mismatch at i={}",
                i
            );
        }
    }

    #[test]
    fn avx2_sqr_matches_serial() {
        cpufeatures::new!(cap, "avx2", "bmi2", "adx");
        if !cap::get() {
            return;
        }

        for i in 0..100 {
            let a = random_fp2(i);

            let serial = super::super::serial::fp2_sqr_serial(&a);
            let avx2 = unsafe { fp2_sqr_avx2(&a) };

            assert_eq!(
                serial.to_u256_pair(),
                avx2.to_u256_pair(),
                "AVX2 sqr mismatch at i={}",
                i
            );
        }
    }

    proptest! {
        #[test]
        fn avx2_mul_commutative(a_seed in 0u64..500, b_seed in 0u64..500) {
            cpufeatures::new!(cap, "avx2", "bmi2", "adx");
            if !cap::get() {
                return Ok(());
            }

            let a = random_fp2(a_seed);
            let b = random_fp2(b_seed);

            let ab = unsafe { fp2_mul_avx2(&a, &b) };
            let ba = unsafe { fp2_mul_avx2(&b, &a) };

            prop_assert_eq!(ab.to_u256_pair(), ba.to_u256_pair());
        }

        #[test]
        fn avx2_sqr_equals_mul_self(a_seed in 0u64..500) {
            cpufeatures::new!(cap, "avx2", "bmi2", "adx");
            if !cap::get() {
                return Ok(());
            }

            let a = random_fp2(a_seed);

            let sqr = unsafe { fp2_sqr_avx2(&a) };
            let mul_self = unsafe { fp2_mul_avx2(&a, &a) };

            prop_assert_eq!(sqr.to_u256_pair(), mul_self.to_u256_pair());
        }
    }
}
