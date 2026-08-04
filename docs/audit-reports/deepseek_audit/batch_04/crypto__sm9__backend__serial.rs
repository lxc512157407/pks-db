//! 纯 Rust 标量后端（兜底实现）
//!
//! 所有平台都可用的纯 Rust 实现，作为 AVX2/NEON 不可用时的兜底。
//! 当前包装了 Fp2Mont 的 Karatsuba 乘法实现。

use crate::crypto::field::montgomery::Fp2Mont;

/// Fp2 Karatsuba 乘法（标量实现，与当前 Fp2Mont::mul 一致）
///
/// 算法：Karatsuba，3 次 Fp 乘法，u² = -2：
///   (a + bu)(c + du) = (ac - 2bd) + (ad + bc)u
/// 其中 ad + bc = (a+b)(c+d) - ac - bd
#[inline(always)]
pub fn fp2_mul_serial(a: &Fp2Mont, b: &Fp2Mont) -> Fp2Mont {
    let ac = a.a.mul(&b.a);
    let bd = a.b.mul(&b.b);
    // Karatsuba 中项：(a+b)(c+d) - ac - bd = ad + bc
    let ad_bc = a
        .a
        .add(&a.b)
        .mul(&b.a.add(&b.b))
        .sub(&ac)
        .sub(&bd);
    // 2bd 用加法替代乘法，避免 to_montgomery
    let two_bd = bd.add(&bd);
    Fp2Mont {
        a: ac.sub(&two_bd), // ac - 2bd（u² = -2）
        b: ad_bc,
        p: a.p,
    }
}

/// Fp2 平方（标量实现，与当前 Fp2Mont::sqr 一致）
///
/// 算法：Complex squaring，2 次 Fp 乘法：
///   (a + bu)² = (a² - 2b²) + 2abu
#[inline(always)]
pub fn fp2_sqr_serial(a: &Fp2Mont) -> Fp2Mont {
    let ab = a.a.mul(&a.b);
    let a2 = a.a.sqr();
    let b2 = a.b.sqr();
    // 2b² 用加法替代乘法，避免 to_montgomery
    let two_b2 = b2.add(&b2);
    Fp2Mont {
        a: a2.sub(&two_b2), // a² - 2b²（u² = -2）
        b: ab.add(&ab),     // 2ab
        p: a.p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::big_int::U256;
    use crate::crypto::field::montgomery::types::Fp2Mont;
    use proptest::prelude::*;

    fn sm9_p() -> U256 {
        // SM9 素数 p
        U256::from_bytes_be(&[
            0xB6, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x39, 0x9C, 0x8C, 0x04, 0x6E, 0x7D, 0xDC, 0x1D,
            0x65, 0x86, 0xC1, 0x6A, 0xE9, 0x1F, 0x8D, 0x02,
            0x1E, 0x90, 0xE4, 0x0D, 0xF4, 0x23, 0x0F, 0x7D,
        ])
        .unwrap()
    }

    fn random_fp2(seed: u64) -> Fp2Mont {
        // 简单确定性随机数生成器，用于测试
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
        // 模约简以确保在有效范围内
        let a = U256 { words: a_words }.rem(&p);
        let b = U256 { words: b_words }.rem(&p);
        Fp2Mont::new(a, b, p)
    }

    #[test]
    fn fp2_mul_matches_direct_impl() {
        for i in 0..100 {
            let a = random_fp2(i);
            let b = random_fp2(i + 1000);

            let serial = fp2_mul_serial(&a, &b);
            let direct = a.mul(&b);

            assert_eq!(
                serial.to_u256_pair(),
                direct.to_u256_pair(),
                "serial mul mismatch at i={}",
                i
            );
        }
    }

    #[test]
    fn fp2_sqr_matches_direct_impl() {
        for i in 0..100 {
            let a = random_fp2(i);

            let serial = fp2_sqr_serial(&a);
            let direct = a.sqr();

            assert_eq!(
                serial.to_u256_pair(),
                direct.to_u256_pair(),
                "serial sqr mismatch at i={}",
                i
            );
        }
    }

    proptest! {
        #[test]
        fn multiplication_commutativity(a_seed in 0u64..1000, b_seed in 0u64..1000) {
            let a = random_fp2(a_seed);
            let b = random_fp2(b_seed);

            let ab = fp2_mul_serial(&a, &b);
            let ba = fp2_mul_serial(&b, &a);

            prop_assert_eq!(ab.to_u256_pair(), ba.to_u256_pair());
        }

        #[test]
        fn multiplication_associativity(a_seed in 0u64..500, b_seed in 0u64..500, c_seed in 0u64..500) {
            let a = random_fp2(a_seed);
            let b = random_fp2(b_seed);
            let c = random_fp2(c_seed);

            let ab_c = fp2_mul_serial(&fp2_mul_serial(&a, &b), &c);
            let a_bc = fp2_mul_serial(&a, &fp2_mul_serial(&b, &c));

            prop_assert_eq!(ab_c.to_u256_pair(), a_bc.to_u256_pair());
        }

        #[test]
        fn multiplication_distributive(a_seed in 0u64..500, b_seed in 0u64..500, c_seed in 0u64..500) {
            let a = random_fp2(a_seed);
            let b = random_fp2(b_seed);
            let c = random_fp2(c_seed);

            let a_bc = fp2_mul_serial(&a, &b.add(&c));
            let ab_ac = fp2_mul_serial(&a, &b).add(&fp2_mul_serial(&a, &c));

            prop_assert_eq!(a_bc.to_u256_pair(), ab_ac.to_u256_pair());
        }

        #[test]
        fn sqr_equals_mul_self(a_seed in 0u64..1000) {
            let a = random_fp2(a_seed);

            let sqr = fp2_sqr_serial(&a);
            let mul_self = fp2_mul_serial(&a, &a);

            prop_assert_eq!(sqr.to_u256_pair(), mul_self.to_u256_pair());
        }
    }
}
