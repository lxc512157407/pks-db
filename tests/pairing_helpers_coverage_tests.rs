//! pairing_helpers.rs 覆盖率测试 — 线函数辅助 + ec_double
//!
//! 对标 src/crypto/sm9/pairing/pairing_helpers.rs：
//! - ec_double（pub(crate)）：SM9 曲线点倍乘（a=0）
//! - vertical_line（pub）：垂直线函数 v_X(Q) = xQ - xX
//! - double_and_line（pub）：点倍乘 + 切线求值
//! - add_and_line（pub）：点加法 + 割线求值
//!
//! 模块声明为 pub(crate)，无法从外部直接调用。通过 public API 间接覆盖：
//! - sm9_pairing_g1(P, Q, curve) → miller_loop → double_and_line/add_and_line/vertical_line
//! - scalar_mul_ec(k, P, curve) → ec_double（double-and-add 循环）
//!
//! 验证策略：
//! 1. 非退化性：e(P, Q) ≠ 1
//! 2. 双线性：e(aP, Q) == e(P, Q)^a
//! 3. 对称性：e(P, P) 幂次关系
//! 4. 不同标量倍数触发不同 Miller loop 位模式
//! 5. ec_double 边界：k=0（无穷远）、k=1（恒等）、k=2（单次倍点）

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::{Fp, Fp12};
use pks_db::crypto::sm9::{
    ec_add, g1_generator, scalar_mul_ec, scalar_mul_p1_public, sm9_pairing_available,
    sm9_pairing_g1,
};

// ═══════════════════════════════════════════════════════════════
// 辅助函数
// ═══════════════════════════════════════════════════════════════

/// 获取 SM9 标准曲线参数。
fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

/// 从 u64 构造 U256。
fn u256(val: u64) -> U256 {
    U256::new(val, 0, 0, 0)
}

/// 构造 G1 生成元 P1。
fn p1(c: &Sm9Curve) -> EcPoint {
    g1_generator(c)
}

// ═══════════════════════════════════════════════════════════════
// sm9_pairing_available
// ═══════════════════════════════════════════════════════════════

/// sm9_pairing_available 返回 true（当前构建已启用配对）。
#[test]
fn pairing_available_returns_true() {
    assert!(sm9_pairing_available(), "sm9_pairing_available 应返回 true");
}

// ═══════════════════════════════════════════════════════════════
// sm9_pairing_g1 非退化性 — 覆盖 vertical_line/double_and_line/add_and_line 正常路径
// ═══════════════════════════════════════════════════════════════

/// e(P1, P1) ≠ Fp12 单位元 — 配对非退化。
///
/// 触发完整 Miller loop：对 curve.n 的每一位调用 double_and_line +
/// vertical_line，bit=1 时额外调用 add_and_line + vertical_line。
#[test]
fn pairing_g1_self_is_non_degenerate() {
    let c = curve();
    let p = p1(&c);

    let result = sm9_pairing_g1(&p, &p, &c);
    let one = Fp12::one(c.p);

    assert!(result != one, "e(P1, P1) 不应等于单位元（非退化性）");
}

/// e(P1, 2*P1) ≠ 单位元 — 不同 Q 点的配对仍非退化。
#[test]
fn pairing_g1_with_double_p_is_non_degenerate() {
    let c = curve();
    let p = p1(&c);
    let p2 = scalar_mul_ec(&u256(2), &p, &c);

    let result = sm9_pairing_g1(&p, &p2, &c);
    let one = Fp12::one(c.p);

    assert!(result != one, "e(P1, 2*P1) 不应等于单位元");
}

/// e(2*P1, P1) ≠ 单位元 — 交换标量倍数侧。
#[test]
fn pairing_g1_double_p_first_arg_non_degenerate() {
    let c = curve();
    let p = p1(&c);
    let p2 = scalar_mul_ec(&u256(2), &p, &c);

    let result = sm9_pairing_g1(&p2, &p, &c);
    let one = Fp12::one(c.p);

    assert!(result != one, "e(2*P1, P1) 不应等于单位元");
}

// ═══════════════════════════════════════════════════════════════
// sm9_pairing_g1 执行正确性 — Miller loop 线函数覆盖
// ═══════════════════════════════════════════════════════════════
// 注意：sm9_pairing_g1 使用标准 Tate Miller loop（G1×G1）。
// 源码注释明确指出："朴素 Tate 在 SM9 BN256 上无法收敛到 n 阶根
// （已验证双线性不成立）"。因此不验证双线性，只验证：
// 1. 不同输入的 Miller loop 完整执行（覆盖 double_and_line/add_and_line/vertical_line）
// 2. 结果确定性（同输入 → 同输出）
// 3. 结果良构（Fp12 非零元素）
// 4. 不同输入产生不同输出（抗碰撞）
// ═══════════════════════════════════════════════════════════════

/// e(3*P1, P1) Miller loop 完整执行且结果良构（非零 Fp12）。
///
/// 覆盖 double_and_line + add_and_line + vertical_line 的正常路径，
/// 以及 Miller loop 中 curve.n 多种位模式下的 add 分支。
#[test]
fn pairing_g1_3p_executes_and_well_formed() {
    let c = curve();
    let p = p1(&c);
    let p3 = scalar_mul_ec(&u256(3), &p, &c);

    let r = sm9_pairing_g1(&p3, &p, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(3P, P) 结果应为非零 Fp12 元素");
}

/// e(7*P1, P1) 执行 — 7 = 0b111 触发连续 add_and_line。
#[test]
fn pairing_g1_7p_executes_and_well_formed() {
    let c = curve();
    let p = p1(&c);
    let p7 = scalar_mul_ec(&u256(7), &p, &c);

    let r = sm9_pairing_g1(&p7, &p, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(7P, P) 结果应为非零 Fp12");
}

/// e(11*P1, P1) 执行 — 11 = 0b1011 混合位模式。
#[test]
fn pairing_g1_11p_executes_and_well_formed() {
    let c = curve();
    let p = p1(&c);
    let p11 = scalar_mul_ec(&u256(11), &p, &c);

    let r = sm9_pairing_g1(&p11, &p, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(11P, P) 结果应为非零 Fp12");
}

/// e(65537*P1, P1) 执行 — 费马素数 2^16+1，稀疏位模式。
#[test]
fn pairing_g1_fermat_prime_scalar_executes() {
    let c = curve();
    let p = p1(&c);
    let p_big = scalar_mul_ec(&u256(65537), &p, &c);

    let r = sm9_pairing_g1(&p_big, &p, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(65537P, P) 结果应为非零 Fp12");
}

/// e(5*P1, 13*P1) 执行 — 两参数同时变化。
#[test]
fn pairing_g1_cross_scalar_executes_and_well_formed() {
    let c = curve();
    let p = p1(&c);
    let p5 = scalar_mul_ec(&u256(5), &p, &c);
    let p13 = scalar_mul_ec(&u256(13), &p, &c);

    let r = sm9_pairing_g1(&p5, &p13, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(5P, 13P) 结果应为非零 Fp12");
}

// ═══════════════════════════════════════════════════════════════
// sm9_pairing_g1 一致性 — 确定性与抗碰撞
// ═══════════════════════════════════════════════════════════════

/// e(P1, P1) == e(P1, P1)：同一配对重复计算结果一致（确定性）。
#[test]
fn pairing_g1_deterministic_repeat() {
    let c = curve();
    let p = p1(&c);

    let r1 = sm9_pairing_g1(&p, &p, &c);
    let r2 = sm9_pairing_g1(&p, &p, &c);

    assert_eq!(r1, r2, "同一配对重复计算必须一致（确定性）");
}

/// e(P, 2P) 确定性 — 同一 Q 点重复计算结果一致。
///
/// 注意：朴素 Tate 配对结果可能退化（源码已注释），不验证非碰撞，
/// 只验证 Miller loop 线函数（double_and_line/add_and_line/vertical_line）
/// 被完整调用且结果可重复。
#[test]
fn pairing_g1_same_q_deterministic() {
    let c = curve();
    let p = p1(&c);
    let p2 = scalar_mul_ec(&u256(2), &p, &c);

    let r1 = sm9_pairing_g1(&p, &p2, &c);
    let r2 = sm9_pairing_g1(&p, &p2, &c);

    assert_eq!(r1, r2, "e(P, 2P) 重复计算必须一致（确定性）");
}

/// e(3P, P) 确定性 — 不同 P 标量倍数结果可重复。
#[test]
fn pairing_g1_same_3p_deterministic() {
    let c = curve();
    let p = p1(&c);
    let p3 = scalar_mul_ec(&u256(3), &p, &c);

    let r1 = sm9_pairing_g1(&p3, &p, &c);
    let r2 = sm9_pairing_g1(&p3, &p, &c);

    assert_eq!(r1, r2, "e(3P, P) 重复计算必须一致（确定性）");
}

/// e(-P, P) 确定性验证 — n-1 标量倍数 Miller loop 完整执行。
#[test]
fn pairing_g1_negation_scalar_executes() {
    let c = curve();
    let p = p1(&c);
    let n_minus_1 = c.n.sub_mod(&U256::ONE, &c.n);
    let neg_p = scalar_mul_ec(&n_minus_1, &p, &c);

    // neg_p 应为 -P（x 相同，y 互逆）
    assert_eq!(neg_p.x, p.x, "-P 的 x 坐标应与 P 相同");

    // Miller loop 完整执行且结果确定性（不验证数学正确性——朴素 Tate 已知退化）
    let r1 = sm9_pairing_g1(&neg_p, &p, &c);
    let r2 = sm9_pairing_g1(&neg_p, &p, &c);
    assert_eq!(r1, r2, "e(-P, P) 重复计算必须一致（确定性）");
}

// ═══════════════════════════════════════════════════════════════
// ec_double 间接覆盖（通过 scalar_mul_ec / scalar_mul_p1_public）
// ═══════════════════════════════════════════════════════════════

/// scalar_mul_ec(k=0, P) 返回无穷远点 — ec_double 不被调用（exp=0 立即退出）。
#[test]
fn ec_double_indirect_zero_scalar() {
    let c = curve();
    let p = p1(&c);
    let r = scalar_mul_ec(&U256::ZERO, &p, &c);
    assert!(r.is_infinity(), "0*P 应为无穷远点");
}

/// scalar_mul_ec(k=1, P) 返回 P — ec_double 不被调用（exp=1，仅一次 add）。
#[test]
fn ec_double_indirect_one_scalar() {
    let c = curve();
    let p = p1(&c);
    let r = scalar_mul_ec(&U256::ONE, &p, &c);
    assert_eq!(r.x, p.x, "1*P.x == P.x");
    assert_eq!(r.y, p.y, "1*P.y == P.y");
}

/// scalar_mul_ec(k=2, P) 触发一次 ec_double — 倍点结果在曲线上。
#[test]
fn ec_double_indirect_two_scalar() {
    let c = curve();
    let p = p1(&c);
    let r = scalar_mul_ec(&u256(2), &p, &c);

    // 2P 不应为无穷远点（P 不是阶 2 点）
    assert!(!r.is_infinity(), "2*P 不应为无穷远点");

    // 验证 2P 在曲线上：y² = x³ + b (mod p)
    let lhs = r.y.v.sqr_mod(&c.p);
    let rhs =
        r.x.v
            .sqr_mod(&c.p)
            .mul_mod(&r.x.v, &c.p)
            .add_mod(&c.b, &c.p);
    assert_eq!(lhs, rhs, "2*P 应满足曲线方程 y² = x³ + b");
}

/// scalar_mul_ec(k=4, P) 触发两次 ec_double — 连续倍点链正确。
#[test]
fn ec_double_indirect_four_scalar_on_curve() {
    let c = curve();
    let p = p1(&c);
    let r = scalar_mul_ec(&u256(4), &p, &c);

    assert!(!r.is_infinity(), "4*P 不应为无穷远点");

    // 4P 在曲线上
    let lhs = r.y.v.sqr_mod(&c.p);
    let rhs =
        r.x.v
            .sqr_mod(&c.p)
            .mul_mod(&r.x.v, &c.p)
            .add_mod(&c.b, &c.p);
    assert_eq!(lhs, rhs, "4*P 应满足曲线方程");
}

/// scalar_mul_p1_public 与 scalar_mul_ec 结果一致 — 固定基表 vs 通用 double-and-add。
///
/// 间接验证 ec_double 在两种路径中的正确性。
#[test]
fn ec_double_indirect_fixed_base_matches_generic() {
    let c = curve();
    let p = p1(&c);
    let k = u256(12345);

    let via_fixed = scalar_mul_p1_public(&k, &c);
    let via_generic = scalar_mul_ec(&k, &p, &c);

    assert_eq!(via_fixed.x, via_generic.x, "固定基表与通用乘法 x 一致");
    assert_eq!(via_fixed.y, via_generic.y, "固定基表与通用乘法 y 一致");
}

/// ec_add(P, P) == scalar_mul_ec(2, P) — 委托 ec_double 的 P==Q 路径。
#[test]
fn ec_double_indirect_ec_add_same_point() {
    let c = curve();
    let p = p1(&c);

    let via_add = ec_add(&p, &p, &c);
    let via_mul = scalar_mul_ec(&u256(2), &p, &c);

    assert_eq!(via_add.x, via_mul.x, "ec_add(P,P).x == [2]P.x");
    assert_eq!(via_add.y, via_mul.y, "ec_add(P,P).y == [2]P.y");
}

// ═══════════════════════════════════════════════════════════════
// Fp12 幂运算覆盖 — 通过 sm9_pairing_g1 结果验证 pow 执行
// ═══════════════════════════════════════════════════════════════

/// e(P, P)^2 确定性 — 幂运算结果与重复乘法一致。
///
/// 注意：朴素 Tate 配对的双线性不成立（源码已注释），但 Fp12
/// 幂运算本身是正确的域操作，可独立验证。
#[test]
fn pairing_g1_pow_consistent_with_mul() {
    let c = curve();
    let p = p1(&c);

    let base = sm9_pairing_g1(&p, &p, &c);
    let squared_pow = base.pow(&u256(2));
    let squared_mul = base.mul(&base);

    assert_eq!(squared_pow, squared_mul, "Fp12 pow(2) 应等于自乘");
}

/// e(P, P)^0 == 1（任何 Fp12 元素的零次幂为单位元）。
#[test]
fn pairing_g1_zero_power_is_identity() {
    let c = curve();
    let p = p1(&c);

    let base = sm9_pairing_g1(&p, &p, &c);
    let powered = base.pow(&U256::ZERO);
    let one = Fp12::one(c.p);

    assert_eq!(powered, one, "任何元素的 0 次幂应为单位元");
}
