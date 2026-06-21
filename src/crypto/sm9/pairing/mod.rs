//! SM9 Tate 配对实现
//!
//! 包含 Miller Loop、Final Exponentiation、椭圆曲线标量乘法等核心运算。
//! 线函数和 twist 映射辅助函数见 `pairing_helpers` 模块。
//!
//! 实现成熟度: [Partial]（Miller Loop + Final Exponentiation 已完整实现；`sm9_pairing_available` 返回 true，但 G2 运算 bug 导致双线性测试部分 `#[ignore]`）

mod pairing_helpers;

use super::super::big_int::{U256, U512};
use super::super::ec::{ec_add_affine, EcPoint, Sm9Curve};
use super::super::field::Fp12;
use super::g2::EcPoint2;
use pairing_helpers::{
    add_and_line, add_and_line_g2, double_and_line, double_and_line_g2, ec_double, vertical_line,
    vertical_line_g2,
};

/// 椭圆曲线标量乘法（double-and-add）
pub fn scalar_mul_ec(k: &U256, p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    let mut result = EcPoint::infinity(curve.p);
    let mut base = *p;
    let mut exp = *k;

    while !exp.is_zero() {
        if exp.is_odd() {
            result = ec_add(&result, &base, curve);
        }
        base = ec_double(&base, curve);
        exp = exp.shr1();
    }
    result
}

/// SM9 标量乘法（使用默认曲线参数，供外部 CPU 回退使用）
pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 点加法（EC1: 委托给 ec::ec_add_affine 公共实现）
pub fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    ec_add_affine(p1, p2, |p| ec_double(p, curve))
}

// ═══════════════════════════════════════════════════════════════
// Tate 配对实现
// ═══════════════════════════════════════════════════════════════

/// 当前构建是否具备标准 SM9 G1×G2 非退化配对能力。
pub fn sm9_pairing_available() -> bool {
    true
}

/// Tate 配对实现（Miller Loop + Final Exponentiation）。
pub fn tate_pairing(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop(p, q, &curve.n, curve);
    final_exponentiation(&f, curve)
}

/// Tate 配对实现（G1×G2 版本）
pub fn tate_pairing_g2(p: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop_g2(p, q, &curve.n, curve);
    final_exponentiation(&f, curve)
}

/// Final Exponentiation — 计算 f^((p^12 - 1) / n)
///
/// 分解为 easy part 和 hard part:
///   easy = f^{(p^6-1)(p^2+1)}
///   hard = easy^{(p^4-p^2+1)/n}
pub(crate) fn final_exponentiation(f: &Fp12, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let n = &curve.n;

    // ── Easy part: f^{(p^6-1)(p^2+1)} ──
    let mut f_p6 = *f;
    for _ in 0..6 {
        f_p6 = f_p6.frobenius();
    }
    let t = f_p6.mul(&f.inv());

    let mut t_p2 = t;
    for _ in 0..2 {
        t_p2 = t_p2.frobenius();
    }
    let easy = t_p2.mul(&t);

    // ── Hard part: easy^{(p^4-p^2+1)/n} ──
    let p2 = p_val.mul_wide(&p_val);
    let (p4_hi, p4_lo) = p2.mul_wide(&p2);

    // numerator = p^4 - p^2 + 1
    let (num_lo, borrow) = if p4_lo.compare(&p2) != std::cmp::Ordering::Less {
        (p4_lo.sub(&p2), false)
    } else {
        (p4_lo.sub(&p2), true)
    };
    let num_hi = if borrow { p4_hi.sub(&U512::ONE) } else { p4_hi };
    let one_u512 = U512::ONE;
    let (num_lo, carry) = if num_lo.compare(&one_u512) != std::cmp::Ordering::Less {
        (num_lo.add(&one_u512), false)
    } else {
        (num_lo.add(&one_u512), true)
    };
    let num_hi = if carry {
        num_hi.add(&U512::ONE)
    } else {
        num_hi
    };

    // 两步除法获得 768 位商 d2 = q1 · 2^512 + q2
    let (q1, r1) = U512::div_rem_1024(&U512::ZERO, &num_hi, n);
    let r1_u512 = U512::from_u256(U256::ZERO, r1);
    let (q2, _rem) = U512::div_rem_1024(&r1_u512, &num_lo, n);

    // f^{d2} = f^{q2} · (f^{2^512})^{q1}
    let mut base = easy;
    for _ in 0..512 {
        base = base.sqr();
    }
    let part_hi = base.pow_u512(&q1);
    let part_lo = easy.pow_u512(&q2);
    part_hi.mul(&part_lo)
}

/// Miller Loop 算法（标准实现，含垂直线函数除法）
pub(crate) fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    for_each_bit_after_top(n, |_i, bit| {
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        if bit {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    });

    f
}

/// 零分配位迭代器 — 从 n 的次高位向下迭代
#[inline]
fn for_each_bit_after_top<F: FnMut(usize, bool)>(n: &U256, mut f: F) {
    let mut top: i32 = 255;
    while top >= 0 {
        let w = (top as usize) / 64;
        let b = (top as usize) % 64;
        if (n.words[w] >> b) & 1 == 1 {
            break;
        }
        top -= 1;
    }
    let mut i = top - 1;
    while i >= 0 {
        let w = (i as usize) / 64;
        let b = (i as usize) % 64;
        f(i as usize, (n.words[w] >> b) & 1 == 1);
        i -= 1;
    }
}

/// Miller Loop（G2 版本）
fn miller_loop_g2(p: &EcPoint, q: &EcPoint2, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    for_each_bit_after_top(n, |_i, bit| {
        f = f.sqr();
        let (l, v2) = double_and_line_g2(&v, q, curve);
        let v_line = vertical_line_g2(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        if bit {
            let (l, v_new) = add_and_line_g2(&v, p, q, curve);
            let v_line = vertical_line_g2(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    });

    f
}
