//! SM9 域代数恒等式验证（Fp2 / Fp6 / Fp12）
//!
//! 这些测试固化域算术的核心代数性质，防止 Fp6::inv、Fp12::mul 等关键函数回归。
//!
//! 历史背景：2026-06-21 修复 Fp6::inv 漏 `·u` 因子的 bug（v³=u 规约缺失），
//! 该 bug 导致 Fp12::inv 错误，进而使 SM9 配对双线性失败。本文件中的测试
//! 直接验证底层代数恒等式，是配对正确性的「第一道防线」。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp12, Fp2, Fp6};

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

fn fp(p: U256, v: u64) -> Fp {
    Fp::new(U256::new(v, 0, 0, 0), p)
}

fn fp2(p: U256, a: u64, b: u64) -> Fp2 {
    Fp2::new(fp(p, a), fp(p, b))
}

fn fp6(p: U256, ax: u64, ay: u64, bx: u64, by: u64, cx: u64, cy: u64) -> Fp6 {
    Fp6 {
        a: fp2(p, ax, ay),
        b: fp2(p, bx, by),
        c: fp2(p, cx, cy),
    }
}

/// 构造非平凡 Fp12 元素（避免 0/1 等平凡情形）
fn sample_fp12(p: U256) -> Fp12 {
    Fp12 {
        a: fp6(p, 1, 2, 3, 4, 5, 6),
        b: fp6(p, 7, 8, 9, 10, 11, 12),
    }
}

// ═════════════════════════════════════════════════════════════════
// Fp6::inv 回归测试（核心 bug 防御）
// ═════════════════════════════════════════════════════════════════

/// Fp6 · Fp6^(-1) 必须等于单位元 1
///
/// Reason: 这是 Fp6::inv 的根本正确性验证。
/// 2026-06-21 曾发生 bug——Fp6::inv 计算范数 N(x) 时漏了 v³=u 规约的 ·u 因子，
/// 导致 inv 结果错误。此测试直接捕获该 bug。
#[test]
fn fp6_mul_inverse_is_one() {
    let p = curve().p;
    let x = fp6(p, 1, 2, 3, 4, 5, 6);

    let x_inv = x.inv();
    let prod = x.mul(&x_inv);
    let one = Fp6::one(p);

    assert_eq!(prod, one, "Fp6: x · x^(-1) 必须等于 1（逆元正确性）");
}

/// Fp6 · Fp6^(-1) 必须等于 1（第二组非平凡数据，扩大覆盖）
#[test]
fn fp6_mul_inverse_is_one_nontrivial() {
    let p = curve().p;
    let x = fp6(p, 0x1234, 0x5678, 0x9ABC, 0xDEF0, 0x1357, 0x2468);

    let x_inv = x.inv();
    let prod = x.mul(&x_inv);
    let one = Fp6::one(p);

    assert_eq!(prod, one, "Fp6: 非平凡数据的逆元也必须满足 x · x^(-1) == 1");
}

// ═════════════════════════════════════════════════════════════════
// Fp12 代数恒等式
// ═════════════════════════════════════════════════════════════════

/// Fp12::sqr 必须等于 Fp12::mul(x, x)
///
/// Reason: sqr 是 hot path（Miller loop 每步都调用），如有 bug 会放大影响。
/// 此测试确保 sqr 实现与 mul 一致。
#[test]
fn fp12_square_equals_self_mul() {
    let p = curve().p;
    let x = sample_fp12(p);

    let sq = x.sqr();
    let mul = x.mul(&x);

    assert_eq!(sq, mul, "Fp12: sqr(x) 必须等于 mul(x, x)");
}

/// Fp12 必须满足 (a+b)² = a² + 2ab + b²
///
/// Reason: 这是环的分配律验证。Fp12 加法和乘法的相容性。
#[test]
fn fp12_square_of_sum_decomposes() {
    let p = curve().p;
    let a = sample_fp12(p);
    let b = sample_fp12(p).frobenius();

    let lhs = a.add(&b).sqr();
    let two_ab = a.mul(&b).add(&a.mul(&b));
    let rhs = a.sqr().add(&two_ab).add(&b.sqr());

    assert_eq!(lhs, rhs, "Fp12: (a+b)² 必须等于 a² + 2ab + b²");
}

/// Fp12 · Fp12^(-1) 必须等于 1
///
/// Reason: 这是 Fp12::inv 的根本正确性。依赖 Fp6::inv 和 Fp6::mul 都正确。
#[test]
fn fp12_mul_inverse_is_one() {
    let p = curve().p;
    let x = sample_fp12(p);

    let x_inv = x.inv();
    let prod = x.mul(&x_inv);
    let one = Fp12::one(p);

    assert_eq!(prod, one, "Fp12: x · x^(-1) 必须等于 1");
}

/// Fp12 Frobenius 应用 12 次必须回到原点（伽罗瓦群阶 = 12）
///
/// Reason: Fp12/Fp 是 12 次伽罗瓦扩张，Frobenius 是生成元，阶为 12。
/// 此测试验证 Frobenius 实现的整体正确性（mul/sqr/pow 链路一致）。
#[test]
fn fp12_frobenius_galois_order_is_twelve() {
    let p = curve().p;
    let x = sample_fp12(p);

    let mut acc = x;
    for _ in 0..12 {
        acc = acc.frobenius();
    }

    assert_eq!(
        acc, x,
        "Fp12: Frobenius 应用 12 次必须回到原点（伽罗瓦群阶=12）"
    );
}

/// Fp12 共轭（conj）必须等于 Fp12 的 6 次 Frobenius
///
/// Reason: Fp6 是 Fp12 的 p^6 固定子域，故 x^{p^6} 把 Fp6 系数固定，
/// 把 w 翻为 -w，即共轭。conj 是 final_exp_easy 的核心运算。
#[test]
fn fp12_conjugate_equals_sixth_frobenius() {
    let p = curve().p;
    let x = sample_fp12(p);

    let conj = x.conj();
    let mut frob6 = x;
    for _ in 0..6 {
        frob6 = frob6.frobenius();
    }

    assert_eq!(
        conj, frob6,
        "Fp12: conj(x) must equal pow(x, p^6) = 6x Frobenius"
    );
}
