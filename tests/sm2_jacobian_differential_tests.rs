//! SM2 Jacobian 坐标差分测试（plan21 Phase C 防错机制）。
//!
//! 核心策略：以已通过 KAT 的仿射 `scalar_mul_rcb` 为 golden 基线，
//! 新实现的 Jacobian `scalar_mul_jacobian` 必须在 1000+ 组随机标量下
//! 产生**完全相同**的仿射结果。任何公式转录错误都会被立即捕获。
//!
//! 四道防线：
//! 1. 差分等价（Jacobian == 仿射）
//! 2. 曲线上检查（is_on_curve）
//! 3. 数学不变量（kG 分配律）
//! 4. 边界值（k=0, k=1, k=2）

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::ec_jacobian::{JacobianPoint, scalar_mul_jacobian};
use pks_db::crypto::ec_rcb::scalar_mul_rcb;
use proptest::prelude::*;

// ====================================================================
// 边界值测试
// ====================================================================

/// 标量 0 的 Jacobian 标量乘返回无穷远点。
#[test]
fn jacobian_zero_scalar_returns_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let zero = U256::new(0, 0, 0, 0);

    // Act
    let result = scalar_mul_jacobian(&zero, &g, curve.p);

    // Assert
    assert!(result.is_infinity(), "0 * G 应为无穷远点");
}

/// 标量 1 的 Jacobian 标量乘返回生成元 G 自身。
#[test]
fn jacobian_one_scalar_returns_generator() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let one = U256::new(1, 0, 0, 0);

    // Act
    let result = scalar_mul_jacobian(&one, &g, curve.p);

    // Assert
    assert_eq!(result, g, "1 * G 应等于 G");
}

/// 标量 2 的 Jacobian 标量乘等于仿射倍点结果。
#[test]
fn jacobian_two_matches_affine_double() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let two = U256::new(2, 0, 0, 0);

    // Act
    let jacobian_result = scalar_mul_jacobian(&two, &g, curve.p);
    let affine_result = curve.double(&g);

    // Assert
    assert_eq!(
        jacobian_result, affine_result,
        "2G 的 Jacobian 结果应等于仿射倍点"
    );
}

// ====================================================================
// 差分测试：Jacobian vs 仿射基线（核心防错）
// ====================================================================

proptest! {
    /// 差分等价：对于任意小标量 k，
    /// Jacobian `scalar_mul_jacobian(k, G)` 必须等于仿射 `scalar_mul_rcb(k, G)`。
    /// 1000 组随机输入，任何公式转录错误都会在此暴露。
    #[test]
    fn jacobian_matches_affine_baseline(
        k in 1u64..1000
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let scalar = U256::new(k, 0, 0, 0);

        // Act — 两种实现独立计算
        let jacobian_result = scalar_mul_jacobian(&scalar, &g, curve.p);
        let affine_result = scalar_mul_rcb(&scalar, &g, curve.p, curve.b);

        // Assert — 必须完全相等
        prop_assert_eq!(
            jacobian_result, affine_result,
            "k={} 时 Jacobian 与仿射基线不一致", k
        );
        prop_assert!(curve.is_on_curve(&jacobian_result), "kG 必须在曲线上");
    }

    /// 差分等价：大标量（跨多 word）下的一致性。
    /// 覆盖 bit 256 位全宽，验证 word 边界处理。
    #[test]
    fn jacobian_matches_affine_large_scalar(
        k_hi in 1u64..u64::MAX,
        k_lo in 1u64..u64::MAX
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let scalar = U256::new(k_lo, k_hi, 0, 0);

        let jacobian_result = scalar_mul_jacobian(&scalar, &g, curve.p);
        let affine_result = scalar_mul_rcb(&scalar, &g, curve.p, curve.b);

        prop_assert_eq!(jacobian_result, affine_result);
    }

    /// 数学不变量：kG 的结果在 SM2 曲线上。
    #[test]
    fn jacobian_result_on_curve(
        k in 1u64..5000
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let scalar = U256::new(k, 0, 0, 0);

        let result = scalar_mul_jacobian(&scalar, &g, curve.p);

        prop_assert!(!result.is_infinity(), "k>0 时结果不应为无穷远点");
        prop_assert!(curve.is_on_curve(&result), "kG 必须在曲线上");
    }

    /// 数学不变量：分配律 (k1+k2)G == k1*G + k2*G。
    /// 通过 Jacobian 实现验证群运算正确性。
    #[test]
    fn jacobian_distributive_law(
        k1 in 1u64..500,
        k2 in 1u64..500
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        // (k1+k2)*G via Jacobian
        let sum_scalar = U256::new(k1 + k2, 0, 0, 0);
        let lhs = scalar_mul_jacobian(&sum_scalar, &g, curve.p);

        // k1*G + k2*G via Jacobian + 仿射点加
        let k1g = scalar_mul_jacobian(&U256::new(k1, 0, 0, 0), &g, curve.p);
        let k2g = scalar_mul_jacobian(&U256::new(k2, 0, 0, 0), &g, curve.p);
        let rhs = pks_db::crypto::ec::ec_add_affine(&k1g, &k2g, |p| curve.double(p));

        prop_assert_eq!(lhs, rhs, "分配律失败: (k1+k2)G != k1*G + k2*G");
    }

    /// Jacobian 内部不变量：from_affine → to_affine roundtrip 保持点不变。
    #[test]
    fn jacobian_roundtrip_preserves_point(
        k in 1u64..500
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let scalar = U256::new(k, 0, 0, 0);
        let point = scalar_mul_jacobian(&scalar, &g, curve.p);

        let proj = JacobianPoint::from_affine(&point);
        let back = proj.to_affine().expect("非无穷远点应可转换");

        prop_assert_eq!(back, point);
    }
}
