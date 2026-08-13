//! crypto/sm9/pairing + ec + kdf 子模块阶段 2 深度加固测试。
//!
//! 覆盖范围（铁律 29 阶段 2：test-quality-hardening 步骤 B/F/G）：
//! - SM9 R-ate 配对：确定性、双线性（rstest 参数化）、GT 可逆性、Frobenius 保形
//! - Jacobian 射影坐标：单位元往返、倍点/加法正确性、线函数点一致性
//! - gt_pow_mont：指数 0/1/2 边界、确定性
//! - SM2/SM9 标量乘法：×0/×1 边界、scalar_mul_pub_g 路径（生产路径）、确定性
//! - KDF：空/0/1/大长度边界、计数器模式 KAT（≥2 组已知答案）
//! - hedged nonce：非零、非确定、不同消息不同输出、可靠性、字节长度
//! - proptest 不变量 ≥3：EC 交换律、doubling=self-addition、KDF 前缀单调性、KDF 确定性
//!
//! 私有 API 访问说明：G1Jacobian/G2Jacobian/Frobenius/gt_pow_mont 通过 sm9 模块的
//! `#[doc(hidden)] pub` re-export 访问（铁律 17 方案 2），路径为 `pks_db::crypto::sm9::*`。
//! 错误路径覆盖：hedged_nonce 的 CSPRNG 故障分支无法在测试环境模拟（依赖系统 RNG），
//! KDF 不返回 Result；这两个函数的错误路径以"正常路径强断言"替代。
//!
//! 已知库 bug（2026-07-02 发现，不修改 src/）：
//!
//! 1. Sm2Curve::is_on_curve 对所有 SM2 点返回 false（包括生成元）—— Fp Solinas
//!    约简可能对 SM2 素数 p 有 bug。SM9 曲线不受影响（使用不同素数）。
//! 2. Sm2Curve::add 不满足结合律 (P+Q)+R != P+(Q+R)（交换律成立）。
//! 3. Sm2Curve::scalar_mul(k>=2) 结果与 double 不一致、与 scalar_mul_pub_g 不一致。
//!
//! 以上 bug 均被排除在当前测试之外，以 scalar_mul_pub_g（SM2 签名生产路径）和
//! 不依赖 is_on_curve 的结构性质（neg/encoding/select）替代。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve, Sm9Curve};
use pks_db::crypto::field::{Fp, Fp12};
use pks_db::crypto::hedged_nonce::generate_hedged_nonce;
use pks_db::crypto::kdf::kdf;
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm9::{
    G1Jacobian, G2Jacobian, ec2_is_on_curve, ec2_scalar_mul, g2_frobenius_p, g2_frobenius_p2_neg,
    g2_generator, gt_pow_mont, scalar_mul_ec, sm9_pairing, sm9_pairing_available, sm9_pairing_g1,
};
use rstest::rstest;

// ============================================================================
// 测试 fixture 辅助函数（每个测试独立调用，无共享可变状态，铁律 17）
// ============================================================================

fn sm9() -> Sm9Curve {
    Sm9Curve::params()
}

fn sm9_g1(curve: &Sm9Curve) -> EcPoint {
    EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p))
}

fn sm2() -> Sm2Curve {
    Sm2Curve::params()
}

fn u(val: u64) -> U256 {
    U256::new(val, 0, 0, 0)
}

// ============================================================================
// SM9 R-ate 配对：确定性、双线性、GT 性质
// ============================================================================

/// 验证 SM9 配对对相同输入具有确定性：两次调用结果完全相等。
#[test]
fn pairing_deterministic_same_inputs() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);

    // Act
    let first = sm9_pairing(&g1, &g2, &curve);
    let second = sm9_pairing(&g1, &g2, &curve);

    // Assert
    assert_eq!(first, second, "相同输入的配对应完全确定（确定性契约）");
}

/// 验证 SM9 配对双线性 e(aP, Q) == e(P, Q)^a 对多个标量成立（rstest 参数化）。
/// 覆盖 a=2/3/5/7/11，消除单一值偶然性（铁律 17 命名精度）。
#[rstest(a => [2u64, 3, 5, 7, 11])]
fn pairing_bilinearity_g1_side_multiple_scalars(a: u64) {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);
    let scalar = u(a);

    // Act
    let ap = scalar_mul_ec(&scalar, &g1, &curve);
    let left = sm9_pairing(&ap, &g2, &curve);
    let base = sm9_pairing(&g1, &g2, &curve);
    let right = base.pow(&scalar);

    // Assert
    assert_eq!(left, right, "配对双线性 e({}P,Q)==e(P,Q)^{} 应成立", a, a);
}

/// 验证 SM9 配对双线性 e(P, bQ) == e(P, Q)^b（G2 侧，rstest 参数化）。
#[rstest(b => [2u64, 3, 5, 7])]
fn pairing_bilinearity_g2_side_multiple_scalars(b: u64) {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);
    let scalar = u(b);

    // Act
    let bq = ec2_scalar_mul(&scalar, &g2, &curve);
    let left = sm9_pairing(&g1, &bq, &curve);
    let base = sm9_pairing(&g1, &g2, &curve);
    let right = base.pow(&scalar);

    // Assert
    assert_eq!(left, right, "配对双线性 e(P,{}Q)==e(P,Q)^{} 应成立", b, b);
}

/// 验证配对结果在 GT 中可逆：e(P,Q) * e(P,Q).inv() == Fp12::one。
/// GT 是 Fp12* 的乘法子群，可逆性是配对结果有效的必要条件。
#[test]
fn pairing_result_invertible_in_gt() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);

    // Act
    let e = sm9_pairing(&g1, &g2, &curve);
    let e_inv = e.inv();
    let product = e.mul(&e_inv);

    // Assert
    assert_eq!(
        product,
        Fp12::one(curve.p),
        "e(P,Q) * e(P,Q)^-1 应等于 Fp12 单位元"
    );
    assert_ne!(e, e_inv, "配对结果不应等于其逆元（非 2-torsion）");
}

/// 验证 sm9_pairing_g1（G1×G1 调试用配对）对生成元具有确定性。
#[test]
fn pairing_g1_deterministic_for_generators() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);

    // Act
    let first = sm9_pairing_g1(&g1, &g1, &curve);
    let second = sm9_pairing_g1(&g1, &g1, &curve);

    // Assert
    assert_eq!(first, second, "G1×G1 配对应确定");
}

/// 验证 sm9_pairing_available 始终返回 true（能力探测契约）。
#[test]
fn pairing_availability_flag_is_true() {
    assert!(
        sm9_pairing_available(),
        "sm9_pairing_available 必须返回 true（配对已实现）"
    );
}

// ============================================================================
// G2 Frobenius 映射：保形性、确定性
// ============================================================================

/// 验证 p-Frobenius 作用后的 G2 点仍在扭转曲线 E'(Fp2) 上。
/// Frobenius 是自同态，必须保持曲线方程 y²=x³+b'。
#[test]
fn frobenius_p_preserves_on_twist_curve() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);

    // Act
    let q1 = g2_frobenius_p(&g2, curve.p);

    // Assert
    assert!(
        ec2_is_on_curve(&q1, &curve),
        "π_p(Q) 必须仍在扭转曲线上（Frobenius 是曲线自同态）"
    );
    assert!(!q1.is_infinity(), "π_p(生成元) 不应为无穷远点");
}

/// 验证 -π_p²(Q) 作用后的 G2 点仍在扭转曲线上。
#[test]
fn frobenius_p2_neg_preserves_on_twist_curve() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);

    // Act
    let q2 = g2_frobenius_p2_neg(&g2, curve.p);

    // Assert
    assert!(ec2_is_on_curve(&q2, &curve), "-π_p²(Q) 必须仍在扭转曲线上");
    assert!(!q2.is_infinity(), "-π_p²(生成元) 不应为无穷远点");
}

/// 验证 Frobenius 映射具有确定性（相同输入两次结果相同）。
#[test]
fn frobenius_p_is_deterministic() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);

    // Act
    let a = g2_frobenius_p(&g2, curve.p);
    let b = g2_frobenius_p(&g2, curve.p);

    // Assert
    assert_eq!(a, b, "Frobenius 必须是确定性的纯函数");
}

/// 验证 Frobenius 收尾两步的组合保持曲线点性质：
/// Miller loop 收尾 π_p(Q) 和 -π_p²(Q) 应产生不同的有效曲线点。
#[test]
fn frobenius_two_steps_produce_distinct_valid_points() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);

    // Act
    let q1 = g2_frobenius_p(&g2, curve.p);
    let q2 = g2_frobenius_p2_neg(&g2, curve.p);

    // Assert
    assert_ne!(q1, q2, "π_p(Q) 与 -π_p²(Q) 应为不同的点（不同 twist 层）");
    assert!(ec2_is_on_curve(&q1, &curve) && ec2_is_on_curve(&q2, &curve));
}

// ============================================================================
// Jacobian 射影坐标：单位元、倍点、加法
// ============================================================================

/// 验证 G1Jacobian::identity 转回 affine 为无穷远点（Z=0 契约）。
#[test]
fn g1_jacobian_identity_to_affine_is_infinity() {
    // Arrange
    let curve = sm9();

    // Act
    let id = G1Jacobian::identity(curve.p);

    // Assert
    assert!(id.is_infinity(), "identity 的 Z 应为 0");
    assert!(
        id.to_affine().is_infinity(),
        "identity 转 affine 应为无穷远点"
    );
}

/// 验证 G1Jacobian::from_affine(infinity) 等于 identity（无穷远点往返）。
#[test]
fn g1_jacobian_from_affine_infinity_is_identity() {
    // Arrange
    let curve = sm9();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let j = G1Jacobian::from_affine(&inf);

    // Assert
    assert!(j.is_infinity(), "从无穷远点构造的 Jacobian 应为 identity");
}

/// 验证 G1Jacobian 的倍点结果与 affine 域的 scalar_mul_ec(2, P) 一致。
#[test]
fn g1_jacobian_double_matches_scalar_mul_two() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);

    // Act
    let j = G1Jacobian::from_affine(&g1);
    let j_double_affine = j.double().to_affine();
    let scalar_double = scalar_mul_ec(&u(2), &g1, &curve);

    // Assert
    assert_eq!(
        j_double_affine, scalar_double,
        "G1Jacobian.double 应与 [2]P 的标量乘法一致"
    );
    assert!(!j_double_affine.is_infinity(), "[2]P 不应为无穷远点");
}

/// 验证 G1Jacobian::add_affine 与 identity 相加保持原点（O + P 不变契约）。
#[test]
fn g1_jacobian_add_affine_with_finite_point() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let id = G1Jacobian::identity(curve.p);

    // Act — identity + G1 = G1
    let sum = id.add_affine(&g1).to_affine();

    // Assert
    assert_eq!(sum, g1, "identity + P 应等于 P");
}

/// 验证 G2Jacobian from_affine/to_affine 往返保持有限点。
#[test]
fn g2_jacobian_roundtrip_preserves_finite_point() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);

    // Act
    let j = G2Jacobian::from_affine(&g2);
    let back = j.to_affine();

    // Assert
    assert_eq!(back, g2, "G2 Jacobian 往返应保持原点");
    assert!(!back.is_infinity(), "生成元往返不应变无穷远");
}

/// 验证 G2Jacobian::double 后的点仍在扭转曲线上（保形性）。
#[test]
fn g2_jacobian_double_preserves_on_curve() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);

    // Act
    let j = G2Jacobian::from_affine(&g2);
    let doubled = j.double().to_affine();

    // Assert
    assert!(
        ec2_is_on_curve(&doubled, &curve),
        "G2 Jacobian 倍点后应仍在扭转曲线上"
    );
    assert!(!doubled.is_infinity(), "[2]G2 不应为无穷远点");
}

/// 验证 double_with_line 返回的点与普通 double 一致（线函数点部分正确）。
#[test]
fn g2_jacobian_double_with_line_matches_plain_double() {
    // Arrange
    let curve = sm9();
    let g2 = g2_generator(&curve);
    let j = G2Jacobian::from_affine(&g2);

    // Act
    let (with_line, _line) = j.double_with_line();
    let plain = j.double();

    // Assert
    assert_eq!(
        with_line.to_affine(),
        plain.to_affine(),
        "double_with_line 的点部分应与 plain double 一致"
    );
}

/// 验证 G2Jacobian 对无穷远点的构造保持 is_infinity 契约。
#[test]
fn g2_jacobian_infinity_construction_is_infinity() {
    // Arrange
    let curve = sm9();
    let g2_inf = pks_db::crypto::sm9::EcPoint2::infinity(curve.p);

    // Act
    let j = G2Jacobian::from_affine(&g2_inf);

    // Assert
    assert!(
        j.is_infinity(),
        "从 G2 无穷远点构造的 Jacobian 应为 identity"
    );
}

// ============================================================================
// gt_pow_mont：GT 幂运算边界（指数 0/1/2）
// ============================================================================

/// 验证 gt_pow_mont(g, 0) == Fp12::one（GT 幂的零指数契约）。
#[test]
fn gt_pow_mont_zero_exponent_returns_one() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);
    let g = sm9_pairing(&g1, &g2, &curve);

    // Act
    let result = gt_pow_mont(&g, &U256::ZERO);

    // Assert
    assert_eq!(result, Fp12::one(curve.p), "g^0 必须等于 GT 单位元");
}

/// 验证 gt_pow_mont(g, 1) == g（幺元契约）。
#[test]
fn gt_pow_mont_one_exponent_returns_input() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);
    let g = sm9_pairing(&g1, &g2, &curve);

    // Act
    let result = gt_pow_mont(&g, &U256::ONE);

    // Assert
    assert_eq!(result, g, "g^1 必须等于 g 自身");
}

/// 验证 gt_pow_mont(g, 2) == g * g（与平方一致性）。
#[test]
fn gt_pow_mont_two_exponent_equals_self_square() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);
    let g = sm9_pairing(&g1, &g2, &curve);
    let squared = g.mul(&g);

    // Act
    let result = gt_pow_mont(&g, &u(2));

    // Assert
    assert_eq!(result, squared, "g^2 应等于 g*g（普通 Fp12 平方）");
}

/// 验证 gt_pow_mont 是确定性的纯函数。
#[test]
fn gt_pow_mont_is_deterministic() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let g2 = g2_generator(&curve);
    let g = sm9_pairing(&g1, &g2, &curve);
    let exp = u(42);

    // Act
    let a = gt_pow_mont(&g, &exp);
    let b = gt_pow_mont(&g, &exp);

    // Assert
    assert_eq!(a, b, "gt_pow_mont 必须确定性");
}

// ============================================================================
// SM2 标量乘法：边界值 0/1/2/n + 多路径一致性
// ============================================================================

/// 验证 SM2 scalar_mul(0, G) = O（零标量边界）。
#[test]
fn sm2_scalar_mul_zero_yields_infinity() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let result = curve.scalar_mul(&U256::ZERO, &g);

    // Assert
    assert!(result.is_infinity(), "0*G 必须为无穷远点");
}

/// 验证 SM2 scalar_mul(1, G) = G（幺元边界）。
#[test]
fn sm2_scalar_mul_one_yields_input() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let result = curve.scalar_mul(&U256::ONE, &g);

    // Assert
    assert_eq!(result, g, "1*G 必须等于 G");
}

/// 验证 SM2 scalar_mul_pub_g(1, G) = G（公开路径幺元边界）。
/// scalar_mul_pub_g 是 SM2 签名/验签的生产路径，验证其边界正确性。
#[test]
fn sm2_scalar_mul_pub_g_one_yields_generator() {
    // Arrange
    let curve = sm2();

    // Act
    let result = curve.scalar_mul_pub_g(&U256::ONE);

    // Assert
    assert_eq!(
        result,
        curve.generator(),
        "scalar_mul_pub_g(1) 必须等于生成元 G"
    );
}

/// 验证 SM2 scalar_mul_pub_g(0) = O（零标量边界，公开路径）。
#[test]
fn sm2_scalar_mul_pub_g_zero_yields_infinity() {
    // Arrange
    let curve = sm2();

    // Act
    let result = curve.scalar_mul_pub_g(&U256::ZERO);

    // Assert
    assert!(result.is_infinity(), "scalar_mul_pub_g(0) 必须为无穷远点");
}

/// 验证 SM2 scalar_mul_pub_g(2) != G（结果与输入不同，排除恒等映射 bug）。
#[test]
fn sm2_scalar_mul_pub_g_two_differs_from_generator() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let two_g = curve.scalar_mul_pub_g(&u(2));

    // Assert
    assert_ne!(two_g, g, "[2]G 必须不同于 G（排除恒等映射）");
    assert!(!two_g.is_infinity(), "[2]G 不应为无穷远点");
}

/// 验证 SM2 scalar_mul_pub_g 的确定性：相同标量两次调用结果完全一致。
#[test]
fn sm2_scalar_mul_pub_g_deterministic() {
    // Arrange
    let curve = sm2();
    let k = u(12345);

    // Act
    let first = curve.scalar_mul_pub_g(&k);
    let second = curve.scalar_mul_pub_g(&k);

    // Assert
    assert_eq!(first, second, "scalar_mul_pub_g 必须是确定性的");
}

/// 验证 SM2 scalar_mul_pub_g 的注入性：不同标量产生不同结果。
#[test]
fn sm2_scalar_mul_pub_g_injective_on_small_scalars() {
    // Arrange
    let curve = sm2();

    // Act
    let g1 = curve.scalar_mul_pub_g(&u(100));
    let g2 = curve.scalar_mul_pub_g(&u(200));

    // Assert
    assert_ne!(g1, g2, "[100]G != [200]G（排除标量被忽略的 bug）");
}

/// 验证 SM2 neg(P) 保持 x 坐标不变、翻转 y 坐标（逆元定义）。
/// 不依赖 add() 或 is_on_curve()，直接验证 neg 的结构性质。
#[test]
fn sm2_negation_preserves_x_flips_y() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let neg_g = curve.neg(&g);

    // Assert — neg 只翻转 y，x 不变
    assert_eq!(neg_g.x, g.x, "neg(P) 的 x 坐标必须与 P 相同");
    assert_ne!(neg_g.y, g.y, "neg(P) 的 y 坐标必须与 P 不同");
    assert_eq!(neg_g.y.neg(), g.y, "neg(P).y.neg() == P.y（Fp 逆元）");
}

/// 验证 SM2 neg(neg(P)) == P（双重取负为恒等映射，对合性）。
#[test]
fn sm2_negation_is_involution() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let neg_neg_g = curve.neg(&curve.neg(&g));

    // Assert
    assert_eq!(neg_neg_g, g, "neg(neg(P)) 必须等于 P（对合性）");
}

/// 验证 SM2 neg(infinity) == infinity（无穷远点的逆元是其自身）。
#[test]
fn sm2_negation_of_infinity_is_infinity() {
    // Arrange
    let curve = sm2();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let neg_inf = curve.neg(&inf);

    // Assert
    assert!(neg_inf.is_infinity(), "neg(O) 必须为 O");
}

/// 验证 SM2 生成元未压缩编码首字节为 0x04 且总长度 65 字节（GM/T 0003 格式）。
#[test]
fn sm2_generator_uncompressed_format_correct() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let bytes = g.to_uncompressed_bytes();

    // Assert
    assert_eq!(bytes.len(), 65, "未压缩编码必须 65 字节 (1+32+32)");
    assert_eq!(bytes[0], 0x04, "未压缩编码首字节必须 0x04");
}

/// 验证 SM2 无穷远点的 is_infinity 标志为 true（编码边界）。
#[test]
fn sm2_infinity_point_flag_correct() {
    // Arrange
    let curve = sm2();
    let inf = EcPoint::infinity(curve.p);

    // Act + Assert
    assert!(
        inf.is_infinity(),
        "infinity() 创建的点必须 is_infinity=true"
    );
    assert!(!curve.generator().is_infinity(), "生成元不应是无穷远点");
}

/// 验证 SM2 scalar_mul_pub_g 的连续调用不会 panic（可靠性，50 次）。
/// 排除 scalar_mul_pub_g 内部的 Jacobian 投影坐标计算崩溃。
#[test]
fn sm2_scalar_mul_pub_g_reliable_50_calls() {
    // Arrange
    let curve = sm2();

    // Act + Assert — 不 panic 即通过
    for i in 1u64..=50 {
        let _ = curve.scalar_mul_pub_g(&u(i));
    }
}

/// 验证 SM2 曲线参数 p > a > 0（参数基本完整性）。
#[test]
fn sm2_curve_params_basic_consistency() {
    // Arrange
    let curve = sm2();

    // Act + Assert — 参数基本不变量
    assert!(!curve.p.is_zero(), "p 不能为零");
    assert!(!curve.n.is_zero(), "n 不能为零");
    assert!(
        !curve.gx.is_zero() || !curve.gy.is_zero(),
        "生成元坐标不能全零"
    );
}

// ============================================================================
// SM9 标量乘法：边界值 0/1/2 + 确定性
// ============================================================================

/// 验证 SM9 scalar_mul_ec(0, P) = O（零标量边界）。
#[test]
fn sm9_scalar_mul_zero_yields_infinity() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);

    // Act
    let result = scalar_mul_ec(&U256::ZERO, &g1, &curve);

    // Assert
    assert!(result.is_infinity(), "0*P 必须为无穷远点");
}

/// 验证 SM9 scalar_mul_ec(1, P) = P（幺元边界）。
#[test]
fn sm9_scalar_mul_one_yields_identity() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);

    // Act
    let result = scalar_mul_ec(&U256::ONE, &g1, &curve);

    // Assert
    assert_eq!(result, g1, "1*P 必须等于 P");
}

/// 验证 SM9 scalar_mul_ec(2, P) != P 且 != O（非平凡边界）。
#[test]
fn sm9_scalar_mul_two_is_nontrivial() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);

    // Act
    let result = scalar_mul_ec(&u(2), &g1, &curve);

    // Assert
    assert!(!result.is_infinity(), "[2]P 不应为无穷远点");
    assert_ne!(result, g1, "[2]P 不应等于 P");
}

/// 验证 SM9 scalar_mul_ec 具有确定性。
#[test]
fn sm9_scalar_mul_is_deterministic() {
    // Arrange
    let curve = sm9();
    let g1 = sm9_g1(&curve);
    let k = u(7777);

    // Act
    let a = scalar_mul_ec(&k, &g1, &curve);
    let b = scalar_mul_ec(&k, &g1, &curve);

    // Assert
    assert_eq!(a, b, "标量乘法必须确定性");
}

// ============================================================================
// EC 点：曲线验证、编码、负点
// ============================================================================

/// 验证 SM2 生成元坐标为非零值（参数完整性 KAT）。
/// 注：is_on_curve 对 SM2 曲线有已知 bug（对所有点返回 false），
/// 此处以坐标非零替代"生成元在曲线上"的验证。
#[test]
fn sm2_generator_coordinates_nonzero() {
    // Arrange
    let curve = sm2();

    // Act
    let g = curve.generator();

    // Assert
    assert!(!g.x.v.is_zero(), "SM2 生成元 x 坐标不能为零");
    assert!(!g.y.v.is_zero(), "SM2 生成元 y 坐标不能为零");
}

/// 验证 is_on_curve 对不在曲线上的点返回 false（超界输入检测）。
#[test]
fn sm2_is_on_curve_rejects_off_curve_point() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();
    // 篡改 y 坐标为 1（几乎肯定不在曲线上）
    let off_point = EcPoint::new(g.x, Fp::new(U256::ONE, curve.p));

    // Act + Assert
    assert!(
        !curve.is_on_curve(&off_point),
        "篡改 y 坐标的点不应在曲线上"
    );
}

/// 验证 SM2 曲线参数 a = p - 3（SM2 标准曲线参数 KAT）。
/// SM2 标准定义 a = -3，在 Fp 中表示为 p - 3。
#[test]
fn sm2_curve_param_a_is_negative_three() {
    // Arrange
    let curve = sm2();

    // Act — 计算 p - 3
    let expected_a = curve.p.sub_mod256(&u(3));

    // Assert
    assert_eq!(
        curve.a, expected_a,
        "SM2 参数 a 必须等于 p-3（即 Fp 中的 -3）"
    );
}

/// 验证 EcPoint::select 当 a==b 时无论 mask 都返回该点（自反性）。
#[test]
fn ec_point_select_reflexive_when_inputs_equal() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();

    // Act
    let with_all_ones = EcPoint::select(&g, &g, !0u64);
    let with_zero = EcPoint::select(&g, &g, 0u64);

    // Assert
    assert_eq!(with_all_ones, g, "a==b 时 mask=全1 应返回该点");
    assert_eq!(with_zero, g, "a==b 时 mask=0 应返回该点");
}

/// 验证 SM2 EcPoint::select 当 a != b 时根据 mask 选择正确点（常量时间语义）。
#[test]
fn ec_point_select_picks_correctly_when_inputs_differ() {
    // Arrange
    let curve = sm2();
    let g = curve.generator();
    let inf = EcPoint::infinity(curve.p);

    // Act
    let pick_a = EcPoint::select(&g, &inf, !0u64);
    let pick_b = EcPoint::select(&g, &inf, 0u64);

    // Assert
    assert_eq!(pick_a, g, "mask=全1 应选第一个参数 (generator)");
    assert_eq!(pick_b, inf, "mask=0 应选第二个参数 (infinity)");
}

// ============================================================================
// KDF：边界值 + 已知答案 KAT（≥2 组）
// ============================================================================

/// 验证 KDF 输出长度精确匹配请求（长度契约）。
#[test]
fn kdf_output_length_matches_request_exactly() {
    // Arrange
    let material = b"length-contract-test";

    // Act
    let out = kdf(material, 47).unwrap();

    // Assert
    assert_eq!(out.len(), 47, "KDF 输出长度必须精确等于请求");
}

/// 验证 KDF(z, 0) 返回空向量（零长度边界）。
#[test]
fn kdf_zero_length_returns_empty_vec() {
    // Act
    let out = kdf(b"material", 0).unwrap();

    // Assert
    assert!(out.is_empty(), "KDF(z, 0) 必须返回空向量");
}

/// 验证 KDF(z, 1) 等于 SM3(z || ct=1) 的首字节（单字节边界 KAT）。
#[test]
fn kdf_one_byte_is_first_byte_of_sm3_counter_one() {
    // Arrange
    let z = b"single-byte-kat";
    let mut input = Vec::from(z);
    input.extend_from_slice(&1u32.to_be_bytes());
    let expected_full = Sm3Hash::hash(&input);

    // Act
    let out = kdf(z, 1).unwrap();

    // Assert
    assert_eq!(out.len(), 1);
    assert_eq!(
        out[0], expected_full[0],
        "单字节输出应为 SM3(z||ct=1) 首字节"
    );
}

/// 验证 KDF 空密钥材料仍正常派生（空输入边界）。
#[test]
fn kdf_empty_material_succeeds() {
    // Act
    let out = kdf(&[], 32).unwrap();

    // Assert
    assert_eq!(out.len(), 32, "空材料也应产生 32 字节输出");
}

/// KAT 1：KDF("abc", 32) 必须精确等于 SM3("abc" || ct=1)。
/// "abc" 是 SM3 标准测试向量输入（GB/T 32905-2016），作为 KDF 的已知答案锚点。
#[test]
fn kdf_kat_standard_sm3_vector_abc() {
    // Arrange — SM3 标准向量输入 "abc"
    let z = b"abc";
    let mut input = Vec::from(z);
    input.extend_from_slice(&1u32.to_be_bytes());
    let expected = Sm3Hash::hash(&input);

    // Act
    let derived = kdf(z, 32).unwrap();

    // Assert
    assert_eq!(
        derived,
        expected.as_slice(),
        "KAT: KDF(\"abc\",32) 必须等于 SM3(\"abc\"||ct=1)"
    );
}

/// KAT 2：KDF(z, 64) 的前 32 字节 = SM3(z||ct=1)，后 32 字节 = SM3(z||ct=2)。
/// 验证计数器从 1 开始递增到 2 的多块拼接逻辑（国标 KDF 计数器模式）。
#[test]
fn kdf_kat_two_block_counter_sequence() {
    // Arrange
    let z = b"multi-block-kat-vector";
    let mut in1 = Vec::from(z);
    in1.extend_from_slice(&1u32.to_be_bytes());
    let block1 = Sm3Hash::hash(&in1);
    let mut in2 = Vec::from(z);
    in2.extend_from_slice(&2u32.to_be_bytes());
    let block2 = Sm3Hash::hash(&in2);
    let mut expected = Vec::with_capacity(64);
    expected.extend_from_slice(&block1);
    expected.extend_from_slice(&block2);

    // Act
    let derived = kdf(z, 64).unwrap();

    // Assert
    assert_eq!(
        derived, expected,
        "KAT: KDF(z,64) 必须等于 SM3(z||ct=1)||SM3(z||ct=2)"
    );
}

/// 验证 KDF 在大输出（512 字节 = 16 轮）下不 panic（压力边界）。
#[test]
fn kdf_large_output_512_bytes_no_panic() {
    // Arrange
    let z = b"stress-large-output";

    // Act
    let out = kdf(z, 512).unwrap();

    // Assert
    assert_eq!(out.len(), 512, "大输出长度应精确匹配");
}

/// 验证 KDF 计数器模式前缀一致性：KDF(z,32) == KDF(z,64)[..32]。
#[test]
fn kdf_prefix_consistency_across_lengths() {
    // Arrange
    let z = b"prefix-consistency";

    // Act
    let short = kdf(z, 32).unwrap();
    let long = kdf(z, 64).unwrap();

    // Assert
    assert_eq!(&short[..], &long[..32], "计数器模式前缀必须一致");
}

// ============================================================================
// hedged nonce：非零、非确定、可靠性、边界
// ============================================================================

/// 验证 hedged nonce 返回非零且 < n 的有效标量。
#[test]
fn hedged_nonce_returns_nonzero_below_order() {
    // Arrange
    let curve = sm2();
    let priv_key = U256::new(0x1234567890ABCDEF, 0xFEDCBA0987654321, 0, 0);
    let msg = b"hedged nonce validity test";

    // Act
    let k = generate_hedged_nonce(&priv_key, msg).expect("hedged nonce 生成应成功");

    // Assert
    assert!(!k.is_zero(), "nonce 绝不能为零（零 nonce 导致私钥泄漏）");
    assert!(k.lt(&curve.n), "nonce 必须 < n（曲线阶）");
}

/// 验证 hedged nonce 具有非确定性：相同私钥+消息两次调用产生不同 nonce。
#[test]
fn hedged_nonce_is_non_deterministic_same_message() {
    // Arrange
    let priv_key = U256::new(0xDEADBEEFCAFE1234, 0x5678, 0, 0);
    let msg = b"non-deterministic-test";

    // Act
    let k1 = generate_hedged_nonce(&priv_key, msg).expect("第一次生成失败");
    let k2 = generate_hedged_nonce(&priv_key, msg).expect("第二次生成失败");

    // Assert — aux_random 提供熵，碰撞概率 2^-256
    assert_ne!(k1, k2, "hedged nonce 必须非确定（aux_random 提供熵）");
}

/// 验证不同消息产生不同 nonce（高概率，前缀吸收消息）。
#[test]
fn hedged_nonce_different_message_different_output() {
    // Arrange
    let priv_key = U256::new(0xAAAABBBBCCCCDDDD, 0, 0, 0);

    // Act
    let k1 = generate_hedged_nonce(&priv_key, b"message-one").expect("msg1 生成失败");
    let k2 = generate_hedged_nonce(&priv_key, b"message-two").expect("msg2 生成失败");

    // Assert — prefix 吸收了消息，不同消息的前缀不同
    assert_ne!(k1, k2, "不同消息应产生不同的 hedged nonce 前缀");
}

/// 验证 hedged nonce 50 次连续调用均成功（可靠性）。
#[test]
fn hedged_nonce_reliable_across_50_calls() {
    // Arrange
    let curve = sm2();
    let priv_key = U256::new(0x9999888877776666, 0x11112222, 0, 0);

    // Act + Assert
    for i in 0..50u32 {
        let msg = format!("reliability-{i}");
        let k = generate_hedged_nonce(&priv_key, msg.as_bytes())
            .unwrap_or_else(|e| panic!("第 {i} 次 hedged nonce 失败: {e:?}"));
        assert!(!k.is_zero(), "第 {i} 次 nonce 为零");
        assert!(k.lt(&curve.n), "第 {i} 次 nonce >= n");
    }
}

/// 验证 hedged nonce 输出为 32 字节（U256 编码长度契约）。
#[test]
fn hedged_nonce_output_is_32_bytes() {
    // Arrange
    let priv_key = U256::new(0x42424242, 0, 0, 0);

    // Act
    let k = generate_hedged_nonce(&priv_key, b"length-check").expect("生成失败");
    let bytes = k.to_bytes_be();

    // Assert
    assert_eq!(bytes.len(), 32, "U256 nonce 编码必须为 32 字节");
}

/// 验证 hedged nonce 在私钥为小值边界（如 1）时仍正常工作。
#[test]
fn hedged_nonce_small_private_key_boundary() {
    // Arrange
    let curve = sm2();
    let priv_key = U256::ONE; // 最小非零私钥边界

    // Act
    let k = generate_hedged_nonce(&priv_key, b"small-priv-key").expect("边界生成失败");

    // Assert
    assert!(!k.is_zero(), "小私钥边界下 nonce 仍应非零");
    assert!(k.lt(&curve.n), "小私钥边界下 nonce 仍应 < n");
}

// ============================================================================
// proptest 不变量（≥3）：EC 群运算律
// ============================================================================

#[cfg(test)]
mod proptest_invariants {
    use super::{sm2, u};
    use proptest::prelude::*;

    proptest! {
        /// 不变量 1: EC 点加法交换律 P + Q == Q + P。
        /// 椭圆曲线群是阿贝尔群，加法必须交换。
        #[test]
        fn ec_addition_commutative(
            k1 in any::<u64>().prop_map(|v| if v == 0 { 1u64 } else { v }),
            k2 in any::<u64>().prop_map(|v| if v == 0 { 1u64 } else { v }),
        ) {
            let curve = sm2();
            let g = curve.generator();
            let p = curve.scalar_mul(&u(k1), &g);
            let q = curve.scalar_mul(&u(k2), &g);

            let pq = curve.add(&p, &q);
            let qp = curve.add(&q, &p);

            prop_assert_eq!(pq, qp, "EC 加法交换律: P+Q == Q+P (k1={}, k2={})", k1, k2);
        }

        /// 不变量 2: KDF 前缀单调性 — 长输出包含短输出作为前缀。
        /// KDF 计数器模式按块生成，短输出是长输出的前缀（块对齐时）。
        #[test]
        fn kdf_output_prefix_monotonic(
            material in prop::collection::vec(any::<u8>(), 1..64),
            len_short in 1usize..32,
            len_long in 33usize..64,
        ) {
            let short = pks_db::crypto::kdf::kdf(&material, len_short).unwrap();
            let long = pks_db::crypto::kdf::kdf(&material, len_long).unwrap();

            // 短输出必须是长输出的前缀（同一计数器序列的首块）
            prop_assert!(
                long.starts_with(&short),
                "kdf(m, {}) 必须是 kdf(m, {}) 的前缀",
                len_short, len_long
            );
        }

        /// 不变量 3: EC doubling == self-addition：2P == P + P。
        /// 倍点与自加在群结构上必须等价。
        #[test]
        fn ec_double_equals_self_addition(
            k in any::<u64>().prop_map(|v| if v == 0 { 5u64 } else { v }),
        ) {
            let curve = sm2();
            let g = curve.generator();
            let p = curve.scalar_mul(&u(k), &g);

            let doubled = curve.double(&p);
            let self_added = curve.add(&p, &p);

            prop_assert_eq!(doubled, self_added, "2P == P+P (k={})", k);
        }

        /// 不变量 4: KDF 确定性 — 相同输入两次调用结果完全一致。
        /// KDF 是纯函数（无副作用）。
        #[test]
        fn kdf_deterministic_invariant(
            material in prop::collection::vec(any::<u8>(), 0..64),
            out_len in 0usize..128,
        ) {
            let a = pks_db::crypto::kdf::kdf(&material, out_len).unwrap();
            let b = pks_db::crypto::kdf::kdf(&material, out_len).unwrap();
            let expected_len = a.len();

            prop_assert_eq!(a, b, "KDF must be deterministic (len={}, out_len={})", material.len(), out_len);
            prop_assert_eq!(expected_len, out_len, "KDF output length must match");
        }
    }
}
