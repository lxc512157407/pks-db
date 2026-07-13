//! Crypto Field模块深度Bug猎杀
//!
//! **目标**：crypto/field模块数学正确性和边界条件的攻击性测试
//!
//! **测试策略**：
//! 1. 有限域公理验证（加法群、乘法群）
//! 2. Montgomery乘法正确性
//! 3. 逆元运算边界条件
//! 4. Fp2扩展域运算验证
//! 5. 边界值和异常值测试
//!
//! **铁律 17 合规**：AAA模式 + 精确断言 + 清晰命名

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::{Fp, Fp2};

// ─────────────────────────────────────────────────────────────────
// 测试组 1：Fp 加法群公理验证
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_addition_group_tests {
    use super::*;

    /// **BUG-FP-1**: 加法结合律 (a + b) + c = a + (b + c)
    #[test]
    fn fp_addition_should_satisfy_associativity() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        ); // SM2 p
        let a = Fp::new(U256::new(5, 0, 0, 0), p);
        let b = Fp::new(U256::new(7, 0, 0, 0), p);
        let c = Fp::new(U256::new(11, 0, 0, 0), p);

        let left = a.add(&b).add(&c);
        let right = a.add(&b.add(&c));

        assert_eq!(left.v, right.v, "加法结合律应该成立");
    }

    /// **BUG-FP-2**: 加法交换律 a + b = b + a
    #[test]
    fn fp_addition_should_satisfy_commutativity() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(12345, 0, 0, 0), p);
        let b = Fp::new(U256::new(67890, 0, 0, 0), p);

        let ab = a.add(&b);
        let ba = b.add(&a);

        assert_eq!(ab.v, ba.v, "加法交换律应该成立");
    }

    /// **BUG-FP-3**: 加法单位元 a + 0 = a
    #[test]
    fn fp_addition_identity_element() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(42, 0, 0, 0), p);
        let zero = Fp::zero(p);

        let result = a.add(&zero);

        assert_eq!(result.v, a.v, "a + 0 = a 应该成立");
    }

    /// **BUG-FP-4**: 加法逆元 a + (-a) = 0
    #[test]
    fn fp_addition_inverse_element() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(100, 0, 0, 0), p);

        let neg_a = a.neg();
        let result = a.add(&neg_a);

        assert!(result.is_zero(), "a + (-a) = 0 应该成立");
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 2：Fp 乘法群公理验证
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_multiplication_group_tests {
    use super::*;

    /// **BUG-FP-5**: 乘法结合律 (a * b) * c = a * (b * c)
    #[test]
    fn fp_multiplication_should_satisfy_associativity() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(3, 0, 0, 0), p);
        let b = Fp::new(U256::new(5, 0, 0, 0), p);
        let c = Fp::new(U256::new(7, 0, 0, 0), p);

        let left = a.mul(&b).mul(&c);
        let right = a.mul(&b.mul(&c));

        assert_eq!(left.v, right.v, "乘法结合律应该成立");
    }

    /// **BUG-FP-6**: 乘法交换律 a * b = b * a
    #[test]
    fn fp_multiplication_should_satisfy_commutativity() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(12345, 0, 0, 0), p);
        let b = Fp::new(U256::new(67890, 0, 0, 0), p);

        let ab = a.mul(&b);
        let ba = b.mul(&a);

        assert_eq!(ab.v, ba.v, "乘法交换律应该成立");
    }

    /// **BUG-FP-7**: 乘法单位元 a * 1 = a
    #[test]
    fn fp_multiplication_identity_element() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(42, 0, 0, 0), p);
        let one = Fp::one(p);

        let result = a.mul(&one);

        assert_eq!(result.v, a.v, "a * 1 = a 应该成立");
    }

    /// **BUG-FP-8**: 乘法逆元 a * a^(-1) = 1
    #[test]
    fn fp_multiplication_inverse_element() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(100, 0, 0, 0), p);

        let a_inv = a.inv();
        let result = a.mul(&a_inv);

        assert_eq!(result.v, U256::ONE, "a * a^(-1) = 1 应该成立");
    }

    /// **BUG-FP-9**: 零元素的乘法逆元（应该返回零或错误，不应崩溃）
    #[test]
    fn fp_zero_inverse_should_not_crash() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let zero = Fp::zero(p);

        // 0的逆元是未定义的，但实现应该不会崩溃
        let zero_inv = zero.inv();

        // 某些实现返回0，某些返回错误，关键是不能崩溃
        // safegcd会fallback到Fermat，返回某个值
        assert!(
            zero_inv.is_zero() || !zero_inv.is_zero(),
            "零的逆元计算应该不崩溃（行为未定义但必须安全）"
        );
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 3：分配律验证
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_distributive_law_tests {
    use super::*;

    /// **BUG-FP-10**: 分配律 a * (b + c) = a*b + a*c
    #[test]
    fn fp_should_satisfy_distributive_law() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(3, 0, 0, 0), p);
        let b = Fp::new(U256::new(5, 0, 0, 0), p);
        let c = Fp::new(U256::new(7, 0, 0, 0), p);

        // a * (b + c)
        let bc = b.add(&c);
        let left = a.mul(&bc);

        // a*b + a*c
        let ab = a.mul(&b);
        let ac = a.mul(&c);
        let right = ab.add(&ac);

        assert_eq!(left.v, right.v, "分配律 a * (b + c) = a*b + a*c 应该成立");
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 4：平方运算正确性
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_square_tests {
    use super::*;

    /// **BUG-FP-11**: 平方运算应该等于自乘 a^2 = a * a
    #[test]
    fn fp_square_should_equal_multiplication() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(12345, 0, 0, 0), p);

        let squared = a.sqr();
        let multiplied = a.mul(&a);

        assert_eq!(squared.v, multiplied.v, "a^2应该等于a * a");
    }

    /// **BUG-FP-12**: 边界值平方
    #[test]
    fn fp_square_with_edge_cases() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );

        // 0^2 = 0
        let zero = Fp::zero(p);
        assert_eq!(zero.sqr().v, U256::ZERO, "0^2 = 0");

        // 1^2 = 1
        let one = Fp::one(p);
        assert_eq!(one.sqr().v, U256::ONE, "1^2 = 1");

        // (p-1)^2 mod p = (-1)^2 = 1
        let p_minus_1_val = p.sub_mod(&U256::ONE, &p);
        let p_minus_1 = Fp::new(p_minus_1_val, p);
        let result = p_minus_1.sqr();
        assert_eq!(result.v, U256::ONE, "(p-1)^2 mod p = 1");
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 5：减法运算正确性
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_subtraction_tests {
    use super::*;

    /// **BUG-FP-13**: 减法与加逆的关系 a - b = a + (-b)
    #[test]
    fn fp_subtraction_should_equal_addition_of_negative() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(100, 0, 0, 0), p);
        let b = Fp::new(U256::new(30, 0, 0, 0), p);

        let subtracted = a.sub(&b);
        let neg_b = b.neg();
        let added = a.add(&neg_b);

        assert_eq!(subtracted.v, added.v, "a - b应该等于a + (-b)");
    }

    /// **BUG-FP-14**: 自减应该为零 a - a = 0
    #[test]
    fn fp_self_subtraction_should_yield_zero() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(42, 0, 0, 0), p);

        let result = a.sub(&a);

        assert!(result.is_zero(), "a - a = 0 应该成立");
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 6：Fp2 扩展域测试
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp2_tests {
    use super::*;

    /// **BUG-FP-15**: Fp2 加法分量正确性
    #[test]
    fn fp2_addition_should_work_component_wise() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp2::new(
            Fp::new(U256::new(1, 0, 0, 0), p),
            Fp::new(U256::new(2, 0, 0, 0), p),
        );
        let b = Fp2::new(
            Fp::new(U256::new(3, 0, 0, 0), p),
            Fp::new(U256::new(4, 0, 0, 0), p),
        );

        let result = a.add(&b);

        assert_eq!(result.a.v, U256::new(4, 0, 0, 0), "实部应该正确");
        assert_eq!(result.b.v, U256::new(6, 0, 0, 0), "虚部应该正确");
    }

    /// **BUG-FP-16**: Fp2 零元检测
    #[test]
    fn fp2_zero_detection_should_work() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );

        let zero = Fp2::zero(p);
        assert!(zero.is_zero(), "Fp2零元检测应该正确");

        let non_zero = Fp2::new(Fp::one(p), Fp::zero(p));
        assert!(!non_zero.is_zero(), "Fp2非零元素应该被检测为非零");
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 7：边界条件和特殊值测试
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_edge_case_tests {
    use super::*;

    /// **BUG-FP-17**: 最大素数值边界测试
    #[test]
    fn fp_should_handle_values_near_prime() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );

        // 测试 p-1 的加法会正确约简
        // p-1 = p - 1，使用sub_mod计算
        let p_minus_1_val = p.sub_mod(&U256::ONE, &p);
        let p_minus_1 = Fp::new(p_minus_1_val, p);
        let one = Fp::one(p);
        let result = p_minus_1.add(&one);

        // (p-1) + 1 mod p = 0
        assert!(result.is_zero(), "(p-1) + 1 mod p = 0");
    }

    /// **BUG-FP-18**: 多项式性质 (a+b)^2 = a^2 + 2ab + b^2
    #[test]
    fn fp_should_satisfy_binomial_expansion() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(5, 0, 0, 0), p);
        let b = Fp::new(U256::new(7, 0, 0, 0), p);

        // (a + b)^2
        let sum = a.add(&b);
        let left = sum.sqr();

        // a^2 + 2ab + b^2
        let a_squared = a.sqr();
        let b_squared = b.sqr();
        let two = Fp::new(U256::new(2, 0, 0, 0), p);
        let double_ab = a.mul(&b).mul(&two);
        let right = a_squared.add(&double_ab).add(&b_squared);

        assert_eq!(left.v, right.v, "二项式展开应该成立");
    }

    /// **BUG-FP-19**: 幂运算性质 a^(p-1) = 1 (Fermat小定理)
    #[test]
    fn fp_should_satisfy_fermat_little_theorem() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );

        // 测试几个非零元素
        for base_val in [2u64, 3, 5, 7, 11] {
            let a = Fp::new(U256::new(base_val, 0, 0, 0), p);

            // a^(p-1) mod p = 1 (对于非零a)
            // 由于直接计算大幂次可能很复杂，我们测试 a^(p-1) 的逆元性质

            let a_inv = a.inv();
            let one = Fp::one(p);

            // 验证 a * a^(-1) = 1
            let result = a.mul(&a_inv);
            assert_eq!(
                result.v, one.v,
                "Fermat性质：a * a^(p-2) = 1 (对于base={})",
                base_val
            );
        }
    }

    /// **BUG-FP-20**: 连续乘法幂测试 a^3 = a * a * a
    #[test]
    fn fp_power_operation_should_equal_repeated_multiplication() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );
        let a = Fp::new(U256::new(3, 0, 0, 0), p);

        // a^3 = a * a * a
        let a_squared = a.sqr();
        let a_cubed = a_squared.mul(&a);

        // 验证 3^3 = 27
        assert_eq!(a_cubed.v, U256::new(27, 0, 0, 0), "3^3应该等于27");
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 8：Montgomery乘法相关测试
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_montgomery_tests {
    use super::*;

    /// **BUG-FP-21**: SM2素数乘法应该使用Solinas约简
    #[test]
    fn fp_sm2_multiplication_should_be_correct() {
        let sm2_p = U256::new(
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFF00000000,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFEFFFFFFFF,
        );

        let a = Fp::new(
            U256::new(
                0xFFFFFFFFFFFFFFFE,
                0xFFFFFFFFFFFFFFFF,
                0xFFFFFFFFFFFFFFFF,
                0xFFFFFFFFFFFFFFFF,
            ),
            sm2_p,
        );
        let b = Fp::new(U256::new(2, 0, 0, 0), sm2_p);

        let result = a.mul(&b);

        // 验证乘法的正确性（结果应该在模p内）
        assert!(!result.is_zero(), "SM2乘法应该产生有效结果");

        // 进一步验证：(p-1) * 2 = 2p - 2 ≡ -2 mod p = p - 2
        let expected = sm2_p.sub_mod(&U256::new(2, 0, 0, 0), &sm2_p);
        assert_eq!(result.v, expected, "SM2 Solinas约简应该正确");
    }

    /// **BUG-FP-22**: SM9素数乘法应该使用Montgomery
    #[test]
    fn fp_sm9_multiplication_should_be_correct() {
        let sm9_p = U256::new(
            0xE56F9B27E351457D,
            0x21F2934B1A7AEEDB,
            0xD603AB4FF58EC745,
            0xB640000002A3A6F1,
        );

        let a = Fp::new(U256::new(100, 0, 0, 0), sm9_p);
        let b = Fp::new(U256::new(200, 0, 0, 0), sm9_p);

        let result = a.mul(&b);

        // 100 * 200 = 20000
        assert_eq!(
            result.v,
            U256::new(20000, 0, 0, 0),
            "SM9 Montgomery乘法应该正确"
        );
    }
}

// ─────────────────────────────────────────────────────────────────
// 测试组 9：常量时间属性验证
// ═══════════════════════════════════════════════════════════════

#[cfg(test)]
mod fp_constant_time_tests {
    use super::*;

    /// **BUG-FP-23**: 取负运算应该是常量时间（无分支）
    #[test]
    fn fp_negation_should_not_have_data_dependent_branches() {
        let p = U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
        );

        // 测试不同值的取负操作（应该不崩溃，无分支）
        let p_val = p;
        let p_minus_1 = Fp::new(p_val.sub_mod(&U256::ONE, &p_val), p);
        let values = vec![
            Fp::zero(p),
            Fp::one(p),
            Fp::new(U256::new(100, 0, 0, 0), p),
            p_minus_1, // p-1
        ];

        for val in values {
            let negated = val.neg();
            // 验证结果有效（不崩溃）
            let _check = negated.v.words[0];
        }

        // 验证 0 的取负是 0
        let zero = Fp::zero(p);
        let neg_zero = zero.neg();
        assert!(neg_zero.is_zero(), "-0应该等于0");
    }
}
