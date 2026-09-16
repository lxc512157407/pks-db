//! miller_loop.rs 专项覆盖率补充测试
//!
//! 补充 sm9_pairing_correctness_tests.rs / pairing_helpers_coverage_tests.rs 未覆盖的路径：
//! - Montgomery 域线函数辅助（line_to_mont / eval_line_at_p_mont / eval_mont_line_at_p_mont）
//!   这些函数只被 precomputed.rs 调用，而 precomputed 路径只能通过
//!   bench_verify_pairing_mont（#[doc(hidden)] pub）访问。
//! - 标准 Miller loop（miller_loop）+ for_each_bit_after_top 的更多位模式
//! - R-ate Miller loop（miller_loop_r_ate）的确定性/一致性

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::Fp12;
use pks_db::crypto::sm9::{
    bench_verify_pairing_mont, ec2_scalar_mul, g1_generator, g2_generator, scalar_mul_ec,
    sm9_pairing, sm9_pairing_g1,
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

/// 构造 G1 生成元。
fn p1(c: &Sm9Curve) -> EcPoint {
    g1_generator(c)
}

// ═══════════════════════════════════════════════════════════════
// bench_verify_pairing_mont — 覆盖 Montgomery 域线函数
// ═══════════════════════════════════════════════════════════════
// bench_verify_pairing_mont 调用链：
//   cached_miller_lines(ppub) → line_to_mont（覆盖）
//   multi_miller_pairing_with_precomputed_second(s, q_id, h, ppub_lines)
//     → multi_miller_loop_with_precomputed_second_mont
//       → eval_line_at_p_mont（覆盖）
//       → eval_mont_line_at_p_mont（覆盖）
// ═══════════════════════════════════════════════════════════════

/// bench_verify_pairing_mont(G1, G2, G1, G2) 结果非退化（≠ Fp12 单位元）。
/// 覆盖 line_to_mont + eval_line_at_p_mont + eval_mont_line_at_p_mont 全路径。
#[test]
fn bench_pairing_mont_non_degenerate() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);

    let result = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let one = Fp12::one(c.p);

    assert!(result != one, "Montgomery 配对应非退化");
}

/// bench_verify_pairing_mont 确定性 — 同输入重复计算结果一致。
#[test]
fn bench_pairing_mont_deterministic() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);

    let r1 = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let r2 = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);

    assert_eq!(r1, r2, "Montgomery 配对应确定性");
}

/// bench_verify_pairing_mont 结果良构（非零 Fp12）。
#[test]
fn bench_pairing_mont_well_formed_nonzero() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);

    let result = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let zero = Fp12::zero(c.p);

    assert!(result != zero, "Montgomery 配对应为非零 Fp12");
}

/// bench_verify_pairing_mont 不同 s 产生不同结果。
#[test]
fn bench_pairing_mont_different_s_different_result() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let s2 = scalar_mul_ec(&u256(2), &g1, &c);

    let r1 = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let r2 = bench_verify_pairing_mont(&s2, &g2, &g1, &g2, &c);

    assert!(r1 != r2, "不同 s 应产生不同配对结果");
}

/// bench_verify_pairing_mont 不同 ppub 产生不同结果。
#[test]
fn bench_pairing_mont_different_ppub_different_result() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let ppub2 = ec2_scalar_mul(&u256(2), &g2, &c);

    let r1 = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let r2 = bench_verify_pairing_mont(&g1, &g2, &g1, &ppub2, &c);

    assert!(
        r1 != r2,
        "不同 ppub 应产生不同配对结果（触发不同 cached_miller_lines）"
    );
}

/// bench_verify_pairing_mont 不同 q_id 产生不同结果。
#[test]
fn bench_pairing_mont_different_q_id_different_result() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let q_id2 = ec2_scalar_mul(&u256(3), &g2, &c);

    let r1 = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let r2 = bench_verify_pairing_mont(&g1, &q_id2, &g1, &g2, &c);

    assert!(r1 != r2, "不同 q_id 应产生不同配对结果");
}

/// bench_verify_pairing_mont 不同 h_p1 产生不同结果。
#[test]
fn bench_pairing_mont_different_h_p1_different_result() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let h2 = scalar_mul_ec(&u256(5), &g1, &c);

    let r1 = bench_verify_pairing_mont(&g1, &g2, &g1, &g2, &c);
    let r2 = bench_verify_pairing_mont(&g1, &g2, &h2, &g2, &c);

    assert!(r1 != r2, "不同 h_p1 应产生不同配对结果");
}

/// bench_verify_pairing_mont 标量倍数一致性 —
/// 用 7*G1 作为 s（0b111 连续 add 路径），验证结果仍良构。
#[test]
fn bench_pairing_mont_scalar_multiple_well_formed() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let s7 = scalar_mul_ec(&u256(7), &g1, &c);

    let result = bench_verify_pairing_mont(&s7, &g2, &g1, &g2, &c);
    let zero = Fp12::zero(c.p);

    assert!(result != zero, "7*G1 作为 s 的 Montgomery 配对应为非零");
}

// ═══════════════════════════════════════════════════════════════
// 标准 Miller loop — 通过 sm9_pairing_g1 覆盖更多位模式
// ═══════════════════════════════════════════════════════════════

/// sm9_pairing_g1(13*P1, P1) 确定性验证 — 标准 Miller loop 完整循环。
///
/// 注：self-pairing(P, P) + curve.n 全阶循环存在固有退化（中间点 v == ±q
/// 时垂直线零元，Fp::inv panic）。🟡-18.68 修复（零逆元静默错改 panic）
/// 暴露了该参数组合超出标准 Miller loop 的定义域；确定性验证改用
/// 非退化的 13*P（覆盖 add_and_line 混合位模式）。
#[test]
fn miller_loop_standard_self_pairing_deterministic() {
    let c = curve();
    let p = p1(&c);
    let p13 = scalar_mul_ec(&u256(13), &p, &c);

    let r1 = sm9_pairing_g1(&p13, &p, &c);
    let r2 = sm9_pairing_g1(&p13, &p, &c);

    assert_eq!(r1, r2, "标准 Miller loop 确定性");
}

/// sm9_pairing_g1(13*P1, P1) — 13=0b1101 混合位模式覆盖 add_and_line 分支。
#[test]
fn miller_loop_standard_13p_well_formed() {
    let c = curve();
    let p = p1(&c);
    let p13 = scalar_mul_ec(&u256(13), &p, &c);

    let r = sm9_pairing_g1(&p13, &p, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(13P, P) 应为非零 Fp12");
}

/// sm9_pairing_g1(P, 17*P) — 17=0b10001 稀疏位模式。
#[test]
fn miller_loop_standard_sparse_bits_well_formed() {
    let c = curve();
    let p = p1(&c);
    let p17 = scalar_mul_ec(&u256(17), &p, &c);

    let r = sm9_pairing_g1(&p, &p17, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(P, 17P) 应为非零 Fp12");
}

// ═══════════════════════════════════════════════════════════════
// R-ate Miller loop — 通过 sm9_pairing 覆盖
// ═══════════════════════════════════════════════════════════════

/// sm9_pairing(P1, G2) 确定性 — R-ate Miller loop 完整循环。
#[test]
fn miller_loop_r_ate_deterministic() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);

    let r1 = sm9_pairing(&g1, &g2, &c);
    let r2 = sm9_pairing(&g1, &g2, &c);

    assert_eq!(r1, r2, "R-ate Miller loop 确定性");
}

/// sm9_pairing(2*P1, G2) 结果良构 — 标量倍数侧变化。
#[test]
fn miller_loop_r_ate_scalar_g1_well_formed() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let g1x2 = scalar_mul_ec(&u256(2), &g1, &c);

    let r = sm9_pairing(&g1x2, &g2, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(2P1, G2) 应为非零 Fp12");
}

/// sm9_pairing(P1, 2*G2) 结果良构 — G2 标量倍数侧变化。
#[test]
fn miller_loop_r_ate_scalar_g2_well_formed() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let g2x2 = ec2_scalar_mul(&u256(2), &g2, &c);

    let r = sm9_pairing(&g1, &g2x2, &c);
    let zero = Fp12::zero(c.p);

    assert!(r != zero, "e(P1, 2G2) 应为非零 Fp12");
}

/// sm9_pairing(P1, G2) 与 sm9_pairing(2*P1, G2) 结果不同 —
/// 验证 R-ate Miller loop 对输入变化敏感。
#[test]
fn miller_loop_r_ate_sensitive_to_g1_change() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let g1x2 = scalar_mul_ec(&u256(2), &g1, &c);

    let r1 = sm9_pairing(&g1, &g2, &c);
    let r2 = sm9_pairing(&g1x2, &g2, &c);

    assert!(r1 != r2, "e(P1,G2) ≠ e(2P1,G2) — 对 G1 变化敏感");
}

/// sm9_pairing(P1, G2) 与 sm9_pairing(P1, 2*G2) 结果不同。
#[test]
fn miller_loop_r_ate_sensitive_to_g2_change() {
    let c = curve();
    let g1 = p1(&c);
    let g2 = g2_generator(&c);
    let g2x2 = ec2_scalar_mul(&u256(2), &g2, &c);

    let r1 = sm9_pairing(&g1, &g2, &c);
    let r2 = sm9_pairing(&g1, &g2x2, &c);

    assert!(r1 != r2, "e(P1,G2) ≠ e(P1,2G2) — 对 G2 变化敏感");
}
