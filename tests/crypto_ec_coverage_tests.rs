//! crypto/ec.rs 覆盖率驱动测试
//!
//! 补全 plan0_crypto_coverage_tests.rs 和 ec_rcb_tests.rs 未覆盖的分支：
//! - ec_add_affine 的 P+(-P)=O 分支、P==Q 倍点分支
//! - EcPoint::select 无分支选择（mask=全1/全0）
//! - EcPoint::to_uncompressed_bytes / to_uncompressed_bytes_into 编码
//! - EcPoint::is_infinity / infinity() / new() 构造与查询
//! - Sm9Curve::params() 参数加载
//! - Sm2Curve::neg(infinity) 边界

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve, Sm9Curve, ec_add_affine};
use pks_db::crypto::field::Fp;

// ============================================================================
// EcPoint 构造与查询
// ============================================================================

/// 验证 EcPoint::infinity() 构造的点被 is_infinity() 识别。
#[test]
fn ec_point_infinity_construction_detected_by_is_infinity() {
    // Arrange — 使用 SM2 曲线的 p
    let curve = Sm2Curve::params();

    // Act
    let inf = EcPoint::infinity(curve.p);

    // Assert
    assert!(
        inf.is_infinity(),
        "infinity() 构造的点应被 is_infinity() 识别"
    );
    assert!(inf.x.is_zero() && inf.y.is_zero(), "无穷远点的 x/y 应为零");
}

/// 验证 EcPoint::new() 构造的有限点不被 is_infinity() 误判。
#[test]
fn ec_point_new_finite_point_not_infinity() {
    // Arrange — 使用 SM2 生成元
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Assert
    assert!(!g.is_infinity(), "有限点不应被 is_infinity() 误判");
}

// ============================================================================
// EcPoint::to_uncompressed_bytes 编码
// ============================================================================

/// 验证 to_uncompressed_bytes 输出格式为 0x04 || x || y（65 字节）。
/// 这是 SEC1 uncompressed 编码契约。
#[test]
fn ec_point_to_uncompressed_bytes_produces_sec1_format() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Act
    let bytes = g.to_uncompressed_bytes();

    // Assert
    assert_eq!(bytes.len(), 65, "未压缩编码应为 65 字节");
    assert_eq!(bytes[0], 0x04, "首字节应为 0x04（SEC1 uncompressed 标识）");
}

/// 验证 to_uncompressed_bytes_into 写入调用方缓冲区，结果与 to_uncompressed_bytes 一致。
#[test]
fn ec_point_to_uncompressed_bytes_into_matches_standalone() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let mut buf = [0u8; 65];

    // Act
    g.to_uncompressed_bytes_into(&mut buf);
    let standalone = g.to_uncompressed_bytes();

    // Assert
    assert_eq!(buf, standalone, "into 缓冲区结果应与独立函数一致");
    assert_eq!(buf[0], 0x04);
}

/// 验证不同点的未压缩编码不同（x/y 不同 → 编码不同）。
#[test]
fn ec_point_uncompressed_bytes_differ_for_different_points() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let g2 = curve.double(&g);

    // Act
    let bytes_g = g.to_uncompressed_bytes();
    let bytes_g2 = g2.to_uncompressed_bytes();

    // Assert
    assert_ne!(bytes_g, bytes_g2, "G 和 2G 的编码应不同");
}

// ============================================================================
// EcPoint::select 无分支选择
// ============================================================================

/// 验证 EcPoint::select 在 mask=全1时返回 a。
#[test]
fn ec_point_select_mask_all_ones_returns_a() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let g2 = curve.double(&g);
    let mask = !0u64; // 全 1

    // Act
    let selected = EcPoint::select(&g, &g2, mask);

    // Assert — mask 全1应选 a（即 g）
    assert_eq!(selected, g, "mask=全1 应返回 a（g）");
    assert_ne!(selected, g2, "mask=全1 不应返回 b（g2）");
}

/// 验证 EcPoint::select 在 mask=0时返回 b。
#[test]
fn ec_point_select_mask_zero_returns_b() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let g2 = curve.double(&g);
    let mask = 0u64;

    // Act
    let selected = EcPoint::select(&g, &g2, mask);

    // Assert — mask=0 应选 b（即 g2）
    assert_eq!(selected, g2, "mask=0 应返回 b（g2）");
    assert_ne!(selected, g, "mask=0 不应返回 a（g）");
}

/// 验证 EcPoint::select 对 infinity 标志的无分支选择。
/// 当 a=infinity, b=finite, mask=全1 → 结果应为 infinity。
#[test]
fn ec_point_select_propagates_infinity_flag() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);
    let g = curve.generator();

    // Act — mask 全1选 a（inf）
    let selected_a = EcPoint::select(&inf, &g, !0u64);
    // mask=0 选 b（g）
    let selected_b = EcPoint::select(&inf, &g, 0u64);

    // Assert
    assert!(
        selected_a.is_infinity(),
        "mask=全1 选 a(infinity) 应为 infinity"
    );
    assert!(!selected_b.is_infinity(), "mask=0 选 b(g) 不应为 infinity");
}

// ============================================================================
// ec_add_affine 分支覆盖
// ============================================================================

/// 验证 ec_add_affine: P + (-P) = O（无穷远点）。
/// 覆盖 L90-91 分支：p1.x == p2.x && p1.y + p2.y == 0。
#[test]
fn ec_add_affine_point_plus_negation_is_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let neg_g = curve.neg(&g);

    // Act
    let sum = ec_add_affine(&g, &neg_g, |p| curve.double(p));

    // Assert
    assert!(sum.is_infinity(), "P + (-P) 应为无穷远点");
}

/// 验证 ec_add_affine: P + P = 2P（调用 double_fn）。
/// 覆盖 L93-95 分支：p1.x == p2.x && p1.y + p2.y != 0 → 倍点。
#[test]
fn ec_add_affine_equal_points_triggers_double_fn() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let g2_expected = curve.double(&g);

    // Act — P + P 应调用 double_fn
    let sum = ec_add_affine(&g, &g, |p| curve.double(p));

    // Assert — 结果应等于 double(G)
    assert_eq!(sum, g2_expected, "P + P 应等于 double(P)");
    assert!(curve.is_on_curve(&sum), "2P 应在曲线上");
}

/// 验证 ec_add_affine: O + P = P（p1 为无穷远点）。
/// 覆盖 L82-83 分支。
#[test]
fn ec_add_affine_infinity_first_returns_second() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);
    let g = curve.generator();

    // Act
    let sum = ec_add_affine(&inf, &g, |p| curve.double(p));

    // Assert
    assert_eq!(sum, g, "O + P 应等于 P");
}

/// 验证 ec_add_affine: P + O = P（p2 为无穷远点）。
/// 覆盖 L85-86 分支。
#[test]
fn ec_add_affine_infinity_second_returns_first() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let sum = ec_add_affine(&g, &inf, |p| curve.double(p));

    // Assert
    assert_eq!(sum, g, "P + O 应等于 P");
}

/// 验证 ec_add_affine 一般加法分支（不同 x 坐标的点相加）。
/// 覆盖 L97-105 分支。
#[test]
fn ec_add_affine_distinct_points_general_formula() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let g2 = curve.double(&g);

    // Act — G + 2G = 3G（不同 x，走一般加法）
    let sum = ec_add_affine(&g, &g2, |p| curve.double(p));

    // Assert — 3G 应在曲线上且不同于 G 和 2G
    assert!(curve.is_on_curve(&sum), "G + 2G 应在曲线上");
    assert_ne!(sum, g, "3G 应不同于 G");
    assert_ne!(sum, g2, "3G 应不同于 2G");
}

// ============================================================================
// Sm2Curve::neg 边界
// ============================================================================

/// 验证 Sm2Curve::neg(infinity) = infinity。
/// 覆盖 L232-233 分支。
#[test]
fn sm2_neg_infinity_returns_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let neg_inf = curve.neg(&inf);

    // Assert
    assert!(neg_inf.is_infinity(), "-O 应为 O");
}

/// 验证 Sm2Curve::neg 有限点后 P + (-P) = O（通过 curve.add）。
#[test]
fn sm2_neg_finite_then_add_yields_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Act
    let neg_g = curve.neg(&g);
    let sum = curve.add(&g, &neg_g);

    // Assert
    assert!(sum.is_infinity(), "P + (-P) 通过 curve.add 应为 O");
}

// ============================================================================
// Sm2Curve::double 边界
// ============================================================================

/// 验证 Sm2Curve::double(infinity) = infinity。
/// 覆盖 L165-166 分支。
#[test]
fn sm2_double_infinity_returns_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let result = curve.double(&inf);

    // Assert
    assert!(result.is_infinity(), "2*O 应为 O");
}

// ============================================================================
// Sm9Curve::params 参数加载
// ============================================================================

/// 验证 Sm9Curve::params() 成功加载所有曲线参数。
/// 覆盖 L262-282：6 个 U256::from_bytes_be + hex_to_bytes 调用。
#[test]
fn sm9_curve_params_loads_all_six_constants() {
    // Act
    let curve = Sm9Curve::params();

    // Assert — 所有参数应为非零（有效曲线参数）
    assert!(!curve.p.is_zero(), "SM9 p 不应为零");
    assert!(!curve.b.is_zero(), "SM9 b 不应为零（b=5）");
    assert!(!curve.n.is_zero(), "SM9 n 不应为零");
    assert!(!curve.gx.is_zero(), "SM9 gx 不应为零");
    assert!(!curve.gy.is_zero(), "SM9 gy 不应为零");

    // 验证 b == 5（GM/T 0044-2025 已知值）
    assert_eq!(curve.b, U256::new(5, 0, 0, 0), "SM9 b 应为 5");
}

/// 验证 Sm9Curve::params() 多次调用返回一致结果（确定性）。
#[test]
fn sm9_curve_params_deterministic_across_calls() {
    // Arrange
    let c1 = Sm9Curve::params();
    let c2 = Sm9Curve::params();

    // Assert
    assert_eq!(c1.p, c2.p, "p 应确定性");
    assert_eq!(c1.n, c2.n, "n 应确定性");
    assert_eq!(c1.gx, c2.gx, "gx 应确定性");
    assert_eq!(c1.gy, c2.gy, "gy 应确定性");
}

// ============================================================================
// EcPoint Debug/Clone/Copy/PartialEq/Eq derive
// ============================================================================

/// 验证 EcPoint Debug 输出包含字段信息。
#[test]
fn ec_point_debug_output_contains_coordinates() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Act
    let debug_str = format!("{:?}", g);

    // Assert
    assert!(debug_str.contains("EcPoint"), "Debug 应包含 EcPoint");
    assert!(
        debug_str.contains("infinity") || debug_str.contains("false"),
        "Debug 应包含 infinity 字段"
    );
}

/// 验证 EcPoint Copy 语义（赋值后原变量仍可用）。
#[test]
fn ec_point_copy_semantics_preserve_original() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Act — Copy 语义
    let g_copy = g;
    let g2 = curve.double(&g); // g 仍可用

    // Assert
    assert_eq!(g_copy, g, "Copy 后原值应不变");
    assert_ne!(g2, g, "2G 应不同于 G");
}

// ============================================================================
// Sm2Curve::scalar_mul（L192-194，确保本测试 binary 覆盖该函数）
// ============================================================================

/// 验证 scalar_mul: 2*G = double(G)，结果在曲线上。
/// 覆盖 L192-194 scalar_mul 函数体（委托给 scalar_mul_rcb）。
#[test]
fn sm2_scalar_mul_2g_matches_double_and_on_curve() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let two = U256::new(2, 0, 0, 0);

    // Act
    let g2_mul = curve.scalar_mul(&two, &g);
    let g2_double = curve.double(&g);

    // Assert — 两种方式得到的 2G 应一致
    assert_eq!(g2_mul, g2_double, "scalar_mul(2,G) 应等于 double(G)");
    assert!(curve.is_on_curve(&g2_mul), "2G 应在曲线上");
}

/// 验证 scalar_mul: 0*G = O（无穷远点）。
#[test]
fn sm2_scalar_mul_zero_scalar_yields_infinity() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let zero = U256::ZERO;

    // Act
    let result = curve.scalar_mul(&zero, &g);

    // Assert
    assert!(result.is_infinity(), "0*G 应为无穷远点");
}

/// 验证 scalar_mul: 1*G = G（恒等）。
#[test]
fn sm2_scalar_mul_one_scalar_yields_input() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let one = U256::new(1, 0, 0, 0);

    // Act
    let result = curve.scalar_mul(&one, &g);

    // Assert
    assert_eq!(result, g, "1*G 应等于 G");
}

// ============================================================================
// Sm2Curve::is_on_curve infinity 边界（L218，确保本 binary 覆盖）
// ============================================================================

/// 验证 is_on_curve(infinity) = true（无穷远点视为在曲线上）。
/// 覆盖 L217-218 分支。
#[test]
fn sm2_is_on_curve_accepts_infinity_point() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);

    // Act + Assert
    assert!(curve.is_on_curve(&inf), "无穷远点应被视为曲线上的点");
}
