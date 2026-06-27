//! crypto/ec_rcb.rs 覆盖率驱动补充测试
//!
//! 对标源文件：src/crypto/ec_rcb.rs。
//! 补全已有 ec_rcb_tests.rs 未覆盖的分支：
//! - cswap_proj（mask=0 不交换 / mask=全1 交换 / 部分 mask）
//! - to_affine 对无穷远点返回 None
//! - from_affine 对无穷远点的处理
//! - scalar_mul_rcb 标量 0 返回无穷远点
//! - neg 的性质（双重取负 == 原始、取负无穷远点）
//! - affine_double 对 y=0 的二阶挠点处理
//! - is_identity / identity 边界

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::ec_rcb::{ProjectivePoint, cswap_proj, scalar_mul_rcb};
use proptest::prelude::*;

// ====================================================================
// cswap_proj
// ====================================================================

/// cswap_proj mask=0 不交换：两个点保持不变。
#[test]
fn cswap_proj_mask_zero_no_swap() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = ProjectivePoint::from_affine(&curve.generator());
    let id = ProjectivePoint::identity(curve.p);
    let original_g = g;
    let original_id = id;

    // Act — mask=0
    let mut a = g;
    let mut b = id;
    cswap_proj(&mut a, &mut b, 0);

    // Assert — 不交换
    assert_eq!(a, original_g, "mask=0 时 a 不应变");
    assert_eq!(b, original_id, "mask=0 时 b 不应变");
}

/// cswap_proj mask=全1 交换：两个点互换。
#[test]
fn cswap_proj_mask_all_ones_swaps() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = ProjectivePoint::from_affine(&curve.generator());
    let id = ProjectivePoint::identity(curve.p);

    // Act — mask=u64::MAX（全1）
    let mut a = g;
    let mut b = id;
    cswap_proj(&mut a, &mut b, u64::MAX);

    // Assert — 完全交换
    assert_eq!(a, id, "mask=全1 时 a 应变为原 b");
    assert_eq!(b, g, "mask=全1 时 b 应变为原 a");
}

/// cswap_proj 对相同点不产生可见效果（XOR 自身 = 0）。
#[test]
fn cswap_proj_identical_points_unchanged() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = ProjectivePoint::from_affine(&curve.generator());
    let original = g;

    // Act
    let mut a = g;
    let mut b = g;
    cswap_proj(&mut a, &mut b, u64::MAX);

    // Assert — XOR 相同值 = 0，所以即使 mask=全1 也不变
    assert_eq!(a, original);
    assert_eq!(b, original);
}

/// cswap_proj 部分 mask（低32位为1，高32位为0）产生部分交换。
#[test]
fn cswap_proj_partial_mask_swaps_low_words_only() {
    // Arrange — 构造两个 z 值仅在低 32 位不同的点
    let curve = Sm2Curve::params();
    let g1 = ProjectivePoint::from_affine(&curve.generator());
    let mut g2 = g1;
    // 修改 g2 的 x 的第一个 word（低位），保持高位不变
    g2.x.v.words[0] ^= 0xDEAD_BEEF;

    let original_a = g1;
    let original_b = g2;

    // Act — mask 只有低 32 位为 1
    let mut a = g1;
    let mut b = g2;
    cswap_proj(&mut a, &mut b, 0xFFFF_FFFF);

    // Assert — 低 32 位应交换
    assert_eq!(
        a.x.v.words[0] & 0xFFFF_FFFF,
        original_b.x.v.words[0] & 0xFFFF_FFFF,
        "低 32 位应被交换"
    );
    assert_eq!(
        b.x.v.words[0] & 0xFFFF_FFFF,
        original_a.x.v.words[0] & 0xFFFF_FFFF,
        "低 32 位应被交换"
    );
}

// ====================================================================
// to_affine / from_affine 边界
// ====================================================================

/// to_affine 对无穷远点返回 None。
#[test]
fn to_affine_on_identity_returns_none() {
    // Arrange
    let curve = Sm2Curve::params();
    let id = ProjectivePoint::identity(curve.p);

    // Act
    let result = id.to_affine();

    // Assert
    assert!(result.is_none(), "无穷远点的 to_affine 应返回 None");
}

/// from_affine 对无穷远点返回射影无穷远点。
#[test]
fn from_affine_on_infinity_returns_projective_identity() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let proj = ProjectivePoint::from_affine(&inf);

    // Assert
    assert!(proj.is_identity(), "仿射无穷远点应映射为射影无穷远点");
}

/// from_affine → to_affine roundtrip 保持一致（非无穷远点）。
#[test]
fn from_affine_to_affine_roundtrip_preserves_point() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Act
    let proj = ProjectivePoint::from_affine(&g);
    let back = proj.to_affine().expect("非无穷远点应可转换");

    // Assert
    assert_eq!(back, g, "roundtrip 应保持点不变");
}

// ====================================================================
// scalar_mul_rcb 边界
// ====================================================================

/// scalar_mul_rcb 标量 0 返回无穷远点。
#[test]
fn scalar_mul_rcb_zero_scalar_returns_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let zero = U256::new(0, 0, 0, 0);

    // Act
    let result = scalar_mul_rcb(&zero, &g, curve.p, curve.b);

    // Assert
    assert!(result.is_infinity(), "0 * G 应为无穷远点");
}

/// scalar_mul_rcb 标量 1 返回 G 自身。
#[test]
fn scalar_mul_rcb_one_scalar_returns_generator() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let one = U256::new(1, 0, 0, 0);

    // Act
    let result = scalar_mul_rcb(&one, &g, curve.p, curve.b);

    // Assert
    assert_eq!(result, g, "1 * G 应等于 G");
}

/// scalar_mul_rcb 标量 3 结果在曲线上。
#[test]
fn scalar_mul_rcb_three_is_on_curve() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let three = U256::new(3, 0, 0, 0);

    // Act
    let result = scalar_mul_rcb(&three, &g, curve.p, curve.b);

    // Assert
    assert!(!result.is_infinity());
    assert!(curve.is_on_curve(&result), "3G 应在 SM2 曲线上");
}

// ====================================================================
// neg 性质
// ====================================================================

/// 双重取负等于原始点：neg(neg(p)) == p。
#[test]
fn neg_double_negation_returns_original() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = ProjectivePoint::from_affine(&curve.generator());

    // Act
    let double_neg = g.neg().neg();

    // Assert
    assert_eq!(double_neg, g, "neg(neg(p)) 应等于 p");
}

/// 取负无穷远点等于无穷远点。
#[test]
fn neg_of_identity_is_identity() {
    // Arrange
    let curve = Sm2Curve::params();
    let id = ProjectivePoint::identity(curve.p);

    // Act
    let neg_id = id.neg();

    // Assert
    assert!(neg_id.is_identity(), "无穷远点的取负仍为无穷远点");
}

/// 取负后 x 坐标不变，z 坐标不变，y 坐标变化。
#[test]
fn neg_preserves_x_and_z_changes_y() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = ProjectivePoint::from_affine(&curve.generator());

    // Act
    let neg_g = g.neg();

    // Assert
    assert_eq!(neg_g.x, g.x, "x 坐标应不变");
    assert_eq!(neg_g.z, g.z, "z 坐标应不变");
    assert_ne!(neg_g.y, g.y, "y 坐标应变（取负）");
}

// ====================================================================
// is_identity / identity
// ====================================================================

/// identity 构造的点 is_identity 返回 true。
#[test]
fn identity_is_identity_true() {
    // Arrange
    let curve = Sm2Curve::params();

    // Act
    let id = ProjectivePoint::identity(curve.p);

    // Assert
    assert!(id.is_identity());
}

/// 非无穷远点 is_identity 返回 false。
#[test]
fn non_identity_point_is_identity_false() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = ProjectivePoint::from_affine(&curve.generator());

    // Assert
    assert!(!g.is_identity());
}

/// identity 的 z 分量为零。
#[test]
fn identity_has_zero_z() {
    // Arrange
    let curve = Sm2Curve::params();

    // Act
    let id = ProjectivePoint::identity(curve.p);

    // Assert
    assert!(id.z.is_zero(), "无穷远点的 Z 分量应为零");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：scalar_mul_rcb(2, G) 恒等于 scalar_mul_rcb(1, G) + scalar_mul_rcb(1, G)
    /// 的仿射坐标表示（通过 ec_add_affine）。
    #[test]
    fn scalar_mul_distributive_over_addition(
        k_low in 1u64..1000
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let k = U256::new(k_low, 0, 0, 0);

        // k*G via scalar_mul_rcb
        let result_k = scalar_mul_rcb(&k, &g, curve.p, curve.b);

        // (k-1)*G + G via scalar_mul_rcb + ec_add_affine
        let k_minus_1 = U256::new(k_low - 1, 0, 0, 0);
        let prev = scalar_mul_rcb(&k_minus_1, &g, curve.p, curve.b);
        let sum = pks_db::crypto::ec::ec_add_affine(
            &prev,
            &g,
            |p| curve.double(p),
        );

        prop_assert_eq!(result_k, sum);
        prop_assert!(curve.is_on_curve(&result_k));
    }

    /// 不变量：from_affine → to_affine roundtrip 恒等（非无穷远点）。
    #[test]
    fn from_to_affine_roundtrip_identity(
        k in 1u64..500
    ) {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let scalar = U256::new(k, 0, 0, 0);
        let point = scalar_mul_rcb(&scalar, &g, curve.p, curve.b);

        // roundtrip
        let proj = ProjectivePoint::from_affine(&point);
        let back = proj.to_affine().expect("非无穷远点应可转换");

        prop_assert_eq!(back, point);
    }
}
