//! crypto/field/fp.rs 素数域 Fp 边界值测试（铁律 29 阶段 2 步骤 B）
//!
//! 对标源文件：src/crypto/field/fp.rs
//!
//! 使用小素数 p = 7 进行测试，避开 SM9_P（Montgomery 分支）与 SM2_P（Solinas 分支），
//! 强制 mul/sqr 走通用 `mul_mod`/`sqr_mod` 路径，行为可手工验证。
//!
//! 覆盖清单：
//! - 构造器：new/zero/one
//! - is_zero 边界（含 v=p 非规约的诚实断言）
//! - add：0/1 单位元、模回绕、近模边界
//! - sub：单位元、负方向模回绕
//! - mul：零因子、单位元、通用模乘
//! - sqr：0/1/近模边界
//! - neg：零元、单位元、p-1

use crate::crypto::big_int::U256;
use crate::crypto::field::Fp;
use rstest::rstest;

// ═══════════════════════════════════════════════════════════════
// 测试 fixture
// ═══════════════════════════════════════════════════════════════

/// 小素数 p = 7（手工可验证；强制走 mul_mod/sqr_mod 通用路径）
const P7: U256 = U256::new(7, 0, 0, 0);

/// 由小整数构造 U256，避免每个用例重复 U256::new(x, 0, 0, 0)（铁律 22）
fn u(x: u64) -> U256 {
    U256::new(x, 0, 0, 0)
}

// ═══════════════════════════════════════════════════════════════
// 构造器
// ═══════════════════════════════════════════════════════════════

/// Fp::new(0, p) 应原样存储 v=0。
#[test]
fn fp_new_with_zero_value_stores_zero() {
    // Arrange
    let expected = Fp::new(u(0), P7);

    // Act
    let got = Fp::new(u(0), P7);

    // Assert
    assert_eq!(got, expected, "Fp::new(0, p) 的 v 应为 0");
    assert!(got.is_zero(), "v=0 时 is_zero 应为 true");
}

/// Fp::zero(p) 应得到零元且 is_zero=true。
#[test]
fn fp_zero_yields_additive_identity() {
    // Arrange — P7

    // Act
    let zero = Fp::zero(P7);

    // Assert
    assert_eq!(zero, Fp::new(u(0), P7), "zero(p) 的 v 应为 0");
    assert!(zero.is_zero(), "零元 is_zero 必须为 true");
}

/// Fp::one(p) 应得到单位元且 is_zero=false。
#[test]
fn fp_one_yields_multiplicative_identity() {
    // Arrange — P7

    // Act
    let one = Fp::one(P7);

    // Assert
    assert_eq!(one, Fp::new(u(1), P7), "one(p) 的 v 应为 1");
    assert!(!one.is_zero(), "单位元 is_zero 必须为 false");
}

// ═══════════════════════════════════════════════════════════════
// is_zero 边界
// ═══════════════════════════════════════════════════════════════

/// v=0 → is_zero=true；v=1 → is_zero=false。
#[rstest]
#[case::zero(Fp::new(u(0), P7), true)]
#[case::one(Fp::new(u(1), P7), false)]
fn fp_is_zero_reflects_raw_value(#[case] elem: Fp, #[case] expected: bool) {
    // Arrange — 参数化用例已构造

    // Act
    let got = elem.is_zero();

    // Assert
    assert_eq!(got, expected, "is_zero 应直接反映原始 v 是否为 0");
}

/// v=p（未规约）的 is_zero 必须为 false。
///
/// 诚实边界断言（铁律 9/13）：Fp::new 不做模规约，v 保持为 p=7，
/// 而 is_zero 检查的是原始 v，因此 7 ≠ 0 → false。
/// 此测试固化“构造器非规范化”这一设计契约，防止误改为自动规约。
#[test]
fn fp_is_zero_false_for_unreduced_modulus_value() {
    // Arrange — v = p = 7（数学上 ≡ 0 mod p，但构造器不规约）
    let unreduced = Fp::new(P7, P7);

    // Act
    let got = unreduced.is_zero();

    // Assert — 原始 v=7，非零
    assert!(
        !got,
        "v=p 未规约时 is_zero 必须为 false（构造器不自动规约）"
    );
}

// ═══════════════════════════════════════════════════════════════
// add 边界（p=7）
// ═══════════════════════════════════════════════════════════════

/// 加法边界：单位元、模回绕、近模边界。
#[rstest]
// 单位元
#[case::zero_plus_zero(0, 0, 0)]
#[case::zero_plus_one(0, 1, 1)]
#[case::one_plus_zero(1, 0, 1)]
// 模回绕：(p-1)+1 = 7 ≡ 0 (mod 7)
#[case::wrap_p_minus_1_plus_1(6, 1, 0)]
// 近模边界：(p-1)+(p-1) = 12 ≡ 5 = p-2 (mod 7)
#[case::near_modulus_p_minus_1_plus_p_minus_1(6, 6, 5)]
fn fp_add_boundary_cases(#[case] a: u64, #[case] b: u64, #[case] expected: u64) {
    // Arrange
    let lhs = Fp::new(u(a), P7);
    let rhs = Fp::new(u(b), P7);

    // Act
    let got = lhs.add(&rhs);

    // Assert
    assert_eq!(
        got,
        Fp::new(u(expected), P7),
        "add 边界: {} + {} mod 7",
        a,
        b
    );
}

// ═══════════════════════════════════════════════════════════════
// sub 边界（p=7）
// ═══════════════════════════════════════════════════════════════

/// 减法边界：单位元、负方向模回绕。
#[rstest]
#[case::zero_minus_zero(0, 0, 0)]
#[case::one_minus_zero(1, 0, 1)]
// 负方向回绕：0-1 = -1 ≡ 6 = p-1 (mod 7)
#[case::wrap_zero_minus_one(0, 1, 6)]
#[case::p_minus_1_minus_p_minus_1(6, 6, 0)]
fn fp_sub_boundary_cases(#[case] a: u64, #[case] b: u64, #[case] expected: u64) {
    // Arrange
    let lhs = Fp::new(u(a), P7);
    let rhs = Fp::new(u(b), P7);

    // Act
    let got = lhs.sub(&rhs);

    // Assert
    assert_eq!(
        got,
        Fp::new(u(expected), P7),
        "sub 边界: {} - {} mod 7",
        a,
        b
    );
}

// ═══════════════════════════════════════════════════════════════
// mul 边界（p=7，走 mul_mod 通用路径）
// ═══════════════════════════════════════════════════════════════

/// 乘法边界：零因子、单位元、通用模乘（含近模边界）。
#[rstest]
// 零因子
#[case::zero_times_zero(0, 0, 0)]
#[case::zero_times_one(0, 1, 0)]
// 乘法单位元
#[case::one_times_one(1, 1, 1)]
// 通用模乘：2*3 = 6
#[case::two_times_three(2, 3, 6)]
// 跨模约简：3*3 = 9 ≡ 2 (mod 7)
#[case::three_times_three_cross_modulus(3, 3, 2)]
// 近模边界：(p-1)*(p-1) = 36 ≡ 1 (mod 7)
#[case::p_minus_1_times_p_minus_1(6, 6, 1)]
fn fp_mul_boundary_cases(#[case] a: u64, #[case] b: u64, #[case] expected: u64) {
    // Arrange
    let lhs = Fp::new(u(a), P7);
    let rhs = Fp::new(u(b), P7);

    // Act
    let got = lhs.mul(&rhs);

    // Assert
    assert_eq!(
        got,
        Fp::new(u(expected), P7),
        "mul 边界: {} * {} mod 7",
        a,
        b
    );
}

// ═══════════════════════════════════════════════════════════════
// sqr 边界（p=7，走 sqr_mod 通用路径）
// ═══════════════════════════════════════════════════════════════

/// 平方边界：0、单位元、跨模约简、近模边界。
#[rstest]
#[case::zero_sqr(0, 0)]
#[case::one_sqr(1, 1)]
#[case::two_sqr(2, 4)]
// 跨模约简：3² = 9 ≡ 2 (mod 7)
#[case::three_sqr_cross_modulus(3, 2)]
// 近模边界：(p-1)² = 36 ≡ 1 (mod 7)
#[case::p_minus_1_sqr(6, 1)]
fn fp_sqr_boundary_cases(#[case] a: u64, #[case] expected: u64) {
    // Arrange
    let elem = Fp::new(u(a), P7);

    // Act
    let got = elem.sqr();

    // Assert
    assert_eq!(got, Fp::new(u(expected), P7), "sqr 边界: {}² mod 7", a);
}

// ═══════════════════════════════════════════════════════════════
// neg 边界（p=7）
// ═══════════════════════════════════════════════════════════════

/// 加法逆元边界：零元自逆、单位元、p-1。
#[rstest]
// 零元：neg(0) = 0（常量时间 mask 分支选 self.v=0）
#[case::zero_self_inverse(0, 0)]
// neg(1) = p-1 = 6
#[case::one_to_p_minus_1(1, 6)]
// neg(p-1) = neg(6) = 1
#[case::p_minus_1_to_one(6, 1)]
fn fp_neg_boundary_cases(#[case] a: u64, #[case] expected: u64) {
    // Arrange
    let elem = Fp::new(u(a), P7);

    // Act
    let got = elem.neg();

    // Assert
    assert_eq!(got, Fp::new(u(expected), P7), "neg 边界: -{} mod 7", a);
}

/// neg 与 add 的一致性：x + neg(x) ≡ 0 (mod p)（群公理闭环验证）。
#[rstest]
#[case::zero(0)]
#[case::one(1)]
#[case::mid(3)]
#[case::p_minus_1(6)]
fn fp_neg_plus_original_is_zero(#[case] a: u64) {
    // Arrange
    let x = Fp::new(u(a), P7);

    // Act
    let sum = x.add(&x.neg());

    // Assert — 群公理：x + (-x) = 0
    assert_eq!(sum, Fp::zero(P7), "x + neg(x) 必须为零元（a={}）", a);
    assert!(
        sum.is_zero(),
        "x + neg(x) 的 is_zero 必须为 true（a={}）",
        a
    );
}
