//! G1 标量乘法与固定基预计算 覆盖率测试。
//!
//! 对标 src/crypto/sm9/pairing/g1_scalar.rs：
//! - g1_generator：SM9 G1 标准生成元 P1 缓存
//! - scalar_mul_p1_public：固定基 P1 公开标量乘（窗口表直接索引）
//! - scalar_mul_p1_secret_window：固定基 P1 秘密标量乘（mask-select 常量时间）
//! - scalar_mul_ec / scalar_mul_ec_public：通用 double-and-add 标量乘
//! - ec_add：点加法（委托 ec_add_affine）
//!
//! 通过铁律17 方案2 暴露 pub(crate)→pub：g1_generator/scalar_mul_p1_public/
//! scalar_mul_p1_secret_window。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::sm9::{
    ec_add, g1_generator, scalar_mul_ec, scalar_mul_ec_public, scalar_mul_p1_public,
    scalar_mul_p1_secret_window,
};

/// 辅助：获取 SM9 曲线参数。
fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

/// 辅助：从 u64 构造 U256。
fn u256(val: u64) -> U256 {
    U256::new(val, 0, 0, 0)
}

// ═══════════════════════════════════════════════════════════════
// g1_generator
// ═══════════════════════════════════════════════════════════════

/// g1_generator 返回非无穷远点（生成元有效）。
#[test]
fn g1_generator_is_not_infinity() {
    // Arrange
    let c = curve();

    // Act
    let p1 = g1_generator(&c);

    // Assert — 生成元是有效曲线点
    assert!(!p1.is_infinity(), "G1 生成元不应为无穷远点");
}

/// g1_generator 多次调用返回同一缓存实例（OnceLock 缓存命中）。
#[test]
fn g1_generator_cache_consistent() {
    // Arrange
    let c = curve();

    // Act — 10 次调用
    let first = g1_generator(&c);
    let samples: Vec<EcPoint> = (0..10).map(|_| g1_generator(&c)).collect();

    // Assert — 全部相等
    for s in &samples {
        assert_eq!(*s, first, "g1_generator 缓存应返回同一坐标");
    }
}

/// g1_generator 坐标与曲线标准 gx/gy 一致。
#[test]
fn g1_generator_matches_curve_params() {
    // Arrange
    let c = curve();

    // Act
    let p1 = g1_generator(&c);

    // Assert — x 坐标等于曲线 gx
    assert_eq!(p1.x.v, c.gx, "生成元 x 应等于 curve.gx");
    assert_eq!(p1.y.v, c.gy, "生成元 y 应等于 curve.gy");
}

// ═══════════════════════════════════════════════════════════════
// scalar_mul_p1_public（公开标量，窗口表直接索引）
// ═══════════════════════════════════════════════════════════════

/// [0]P1 应为无穷远点。
#[test]
fn scalar_mul_p1_public_zero_is_infinity() {
    // Arrange
    let c = curve();

    // Act
    let r = scalar_mul_p1_public(&U256::ZERO, &c);

    // Assert
    assert!(r.is_infinity(), "[0]P1 应为无穷远点");
}

/// [1]P1 应等于 P1（单位元）。
#[test]
fn scalar_mul_p1_public_one_is_generator() {
    // Arrange
    let c = curve();
    let p1 = g1_generator(&c);

    // Act
    let r = scalar_mul_p1_public(&U256::ONE, &c);

    // Assert
    assert_eq!(r, p1, "[1]P1 应等于生成元 P1");
}

/// [n]P1 应为无穷远点（n 为曲线阶，群阶验证）。
#[test]
fn scalar_mul_p1_public_order_is_infinity() {
    // Arrange
    let c = curve();

    // Act — [n]P1
    let r = scalar_mul_p1_public(&c.n, &c);

    // Assert — 群阶处应为无穷远
    assert!(r.is_infinity(), "[n]P1 应为无穷远点");
}

/// [2]P1 应等于 P1+P1 = ec_double(P1)，验证固定基表与通用乘法一致。
#[test]
fn scalar_mul_p1_public_matches_scalar_mul_ec() {
    // Arrange
    let c = curve();
    let p1 = g1_generator(&c);
    let k = u256(12345);

    // Act
    let via_fixed = scalar_mul_p1_public(&k, &c);
    let via_generic = scalar_mul_ec(&k, &p1, &c);

    // Assert — 固定基表与通用算法结果一致
    assert_eq!(via_fixed, via_generic, "固定基乘法应与通用乘法一致");
}

/// 不同标量产生不同结果（非退化）。
#[test]
fn scalar_mul_p1_public_different_scalars_different_results() {
    // Arrange
    let c = curve();

    // Act
    let a = scalar_mul_p1_public(&u256(7), &c);
    let b = scalar_mul_p1_public(&u256(11), &c);

    // Assert
    assert_ne!(a, b, "不同标量应产生不同结果");
}

/// 交换律：[a+b]P1 == [a]P1 + [b]P1。
#[test]
fn scalar_mul_p1_public_distributive() {
    // Arrange
    let c = curve();
    let a = u256(100);
    let b = u256(200);
    let sum = a.add_mod256(&b);

    // Act
    let combined = scalar_mul_p1_public(&sum, &c);
    let parts = ec_add(
        &scalar_mul_p1_public(&a, &c),
        &scalar_mul_p1_public(&b, &c),
        &c,
    );

    // Assert
    assert_eq!(combined, parts, "[a+b]P1 == [a]P1 + [b]P1");
}

// ═══════════════════════════════════════════════════════════════
// scalar_mul_p1_secret_window（秘密标量，mask-select 常量时间）
// ═══════════════════════════════════════════════════════════════

/// [0]P1（秘密路径）应为无穷远点。
#[test]
fn scalar_mul_p1_secret_window_zero_is_infinity() {
    // Arrange
    let c = curve();

    // Act
    let r = scalar_mul_p1_secret_window(&U256::ZERO, &c);

    // Assert
    assert!(r.is_infinity(), "秘密路径 [0]P1 应为无穷远点");
}

/// [1]P1（秘密路径）应等于生成元。
#[test]
fn scalar_mul_p1_secret_window_one_is_generator() {
    // Arrange
    let c = curve();
    let p1 = g1_generator(&c);

    // Act
    let r = scalar_mul_p1_secret_window(&U256::ONE, &c);

    // Assert
    assert_eq!(r, p1, "秘密路径 [1]P1 应等于生成元");
}

/// 秘密路径与公开路径结果一致（同一标量）。
#[test]
fn scalar_mul_p1_secret_matches_public() {
    // Arrange
    let c = curve();
    let k = u256(98765);

    // Act
    let secret = scalar_mul_p1_secret_window(&k, &c);
    let public = scalar_mul_p1_public(&k, &c);

    // Assert — 两条路径数学结果相同
    assert_eq!(secret, public, "秘密/公开路径同标量应结果一致");
}

/// 秘密路径与通用 scalar_mul_ec 一致。
#[test]
fn scalar_mul_p1_secret_window_matches_scalar_mul_ec() {
    // Arrange
    let c = curve();
    let p1 = g1_generator(&c);
    let k = u256(424242);

    // Act
    let via_secret = scalar_mul_p1_secret_window(&k, &c);
    let via_generic = scalar_mul_ec(&k, &p1, &c);

    // Assert
    assert_eq!(via_secret, via_generic, "秘密路径应与通用乘法一致");
}

/// [n]P1（秘密路径）应为无穷远点（群阶）。
#[test]
fn scalar_mul_p1_secret_window_order_is_infinity() {
    // Arrange
    let c = curve();

    // Act
    let r = scalar_mul_p1_secret_window(&c.n, &c);

    // Assert
    assert!(r.is_infinity(), "秘密路径 [n]P1 应为无穷远点");
}

// ═══════════════════════════════════════════════════════════════
// scalar_mul_ec / scalar_mul_ec_public（通用 double-and-add）
// ═══════════════════════════════════════════════════════════════

/// [0]G 应为无穷远点。
#[test]
fn scalar_mul_ec_zero_is_infinity() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);

    // Act
    let r = scalar_mul_ec(&U256::ZERO, &p, &c);

    // Assert
    assert!(r.is_infinity(), "[0]G 应为无穷远点");
}

/// [1]G 应等于 G。
#[test]
fn scalar_mul_ec_one_is_identity() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);

    // Act
    let r = scalar_mul_ec(&U256::ONE, &p, &c);

    // Assert
    assert_eq!(r, p, "[1]G 应等于 G");
}

/// scalar_mul_ec_public 使用默认曲线，结果应与带曲线参数版本一致。
#[test]
fn scalar_mul_ec_public_matches_with_curve() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);
    let k = u256(555);

    // Act
    let with_curve = scalar_mul_ec(&k, &p, &c);
    let public = scalar_mul_ec_public(&k, &p);

    // Assert
    assert_eq!(with_curve, public, "public 版本应与默认曲线一致");
}

/// [n]G 应为无穷远点（群阶）。
#[test]
fn scalar_mul_ec_order_is_infinity() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);

    // Act
    let r = scalar_mul_ec(&c.n, &p, &c);

    // Assert
    assert!(r.is_infinity(), "[n]G 应为无穷远点");
}

// ═══════════════════════════════════════════════════════════════
// ec_add（点加法，委托 ec_add_affine）
// ═══════════════════════════════════════════════════════════════

/// P + 无穷远点 == P（单位元）。
#[test]
fn ec_add_with_infinity_is_identity() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);
    let inf = EcPoint::infinity(c.p);

    // Act
    let r = ec_add(&p, &inf, &c);

    // Assert
    assert_eq!(r, p, "P + O 应等于 P");
}

/// 无穷远点 + P == P。
#[test]
fn ec_add_infinity_with_point_is_point() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);
    let inf = EcPoint::infinity(c.p);

    // Act
    let r = ec_add(&inf, &p, &c);

    // Assert
    assert_eq!(r, p, "O + P 应等于 P");
}

/// P + P == [2]P（点加与标量乘一致性）。
#[test]
fn ec_add_point_to_itself_equals_double() {
    // Arrange
    let c = curve();
    let p = g1_generator(&c);

    // Act
    let added = ec_add(&p, &p, &c);
    let doubled = scalar_mul_ec(&u256(2), &p, &c);

    // Assert
    assert_eq!(added, doubled, "P + P 应等于 [2]P");
}
