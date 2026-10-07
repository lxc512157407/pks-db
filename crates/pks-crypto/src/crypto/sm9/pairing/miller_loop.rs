//! Miller Loop 实现（标准 + R-ate）
//!
//! 包含线函数求值辅助、标准 Miller Loop、SM9 R-ate Miller Loop。
//! 拆分自 pairing/mod.rs（Plan 21 Phase 1，铁律 2）。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use crate::crypto::big_int::U256;
use crate::crypto::ec::{EcPoint, Sm9Curve};
use crate::crypto::field::montgomery::{Fp2Mont, FpMont, LineEvalMont};
use crate::crypto::field::{Fp, Fp2, Fp12, LineEval};

use super::super::g2::EcPoint2;
use super::pairing_helpers::{add_and_line, double_and_line, vertical_line};

// ═══════════════════════════════════════════════════════════════
// R-ate Miller loop 参数与线函数辅助
// ═══════════════════════════════════════════════════════════════

/// R-ate Miller loop 参数 T = 6s+2（SM9 BN256 Optimal Ate pairing 标准参数）
const T_LOOP_PARAM: u128 = 0x0002_4000_0000_0215_D93E;

/// T_LOOP_PARAM 的有效位数（不含最高位），用于 Miller loop 循环范围
const T_BITS: u32 = 65;

/// Fp 标量乘 Fp2：s · (a + bu) = s·a + s·b·u
fn fp_mul_fp2(s: &Fp, x: &Fp2) -> Fp2 {
    Fp2::new(s.mul(&x.a), s.mul(&x.b))
}

/// 将线函数系数与 G1 点 P 的坐标结合（线函数在 P 点处求值）
pub(super) fn eval_line_at_p(line: &LineEval, px: &Fp, py: &Fp) -> LineEval {
    LineEval {
        a: fp_mul_fp2(py, &line.a),
        b: line.b,
        c: fp_mul_fp2(px, &line.c),
    }
}

pub(super) fn line_to_mont(line: &LineEval, p: U256) -> LineEvalMont {
    LineEvalMont {
        a: Fp2Mont::new(line.a.a.v, line.a.b.v, p),
        b: Fp2Mont::new(line.b.a.v, line.b.b.v, p),
        c: Fp2Mont::new(line.c.a.v, line.c.b.v, p),
    }
}

pub(super) fn eval_line_at_p_mont(line: &LineEval, px: &Fp, py: &Fp, p: U256) -> LineEvalMont {
    let evaluated = eval_line_at_p(line, px, py);
    line_to_mont(&evaluated, p)
}

pub(super) fn eval_mont_line_at_p_mont(
    line: &LineEvalMont,
    px: &FpMont,
    py: &FpMont,
) -> LineEvalMont {
    LineEvalMont {
        a: line.a.mul_fp(py),
        b: line.b,
        c: line.c.mul_fp(px),
    }
}

// ═══════════════════════════════════════════════════════════════
// 标准 Miller Loop
// ═══════════════════════════════════════════════════════════════

/// Miller Loop 算法（标准实现，含垂直线函数除法）
pub(crate) fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    for_each_bit_after_top(n, |_i, bit| {
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        // 退化输入守卫（2026-10-02）：p==q 的调试用 G1×G1 自配对会走到
        // v2.x==q.x 的退化垂直线（v_line=0），Fp12::inv() 触发 🟡-18.68
        // fail-fast panic。数学上垂直线除法本就假设 p≠q；退化时跳过该除法
        // （等价除以 1），保证确定性且不 panic。
        f = if v_line.is_zero() { f.mul(&l) } else { f.mul(&l).mul(&v_line.inv()) };
        v = v2;

        if bit {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = if v_line.is_zero() { f.mul(&l) } else { f.mul(&l).mul(&v_line.inv()) };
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

// ═══════════════════════════════════════════════════════════════
// R-ate Miller loop（SM9 标准）
// ═══════════════════════════════════════════════════════════════

/// R-ate Miller loop（不做最终幂）。
///
/// 计算 f = MillerLoop(Q, P)，其中 Q ∈ G2（倍乘），P ∈ G1（求值点）。
pub fn miller_loop_r_ate(q: &EcPoint2, p: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut t = super::jacobian::G2Jacobian::from_affine(q);
    let mut f = Fp12::one(p_val);

    // — 主循环：扫描 T_LOOP_PARAM 的 bit 64..0 —
    for i in (0..T_BITS).rev() {
        f = f.sqr();

        // 点倍 + 切线
        let (t2, line) = t.double_with_line();
        t = t2;
        f = f.mul_by_line(&eval_line_at_p(&line, &p.x, &p.y));

        // 当前位为 1 时加点 Q + 割线
        if (T_LOOP_PARAM >> i) & 1 == 1 {
            let (t_new, line2) = t.add_with_line(q);
            t = t_new;
            f = f.mul_by_line(&eval_line_at_p(&line2, &p.x, &p.y));
        }
    }

    // — Frobenius 收尾两步：T += π₁(Q), T += -π₂(Q) —
    let q1 = super::frobenius::g2_frobenius_p(q, p_val);
    let q2 = super::frobenius::g2_frobenius_p2_neg(q, p_val);

    let (t_after_q1, line_q1) = t.add_with_line(&q1);
    f = f.mul_by_line(&eval_line_at_p(&line_q1, &p.x, &p.y));

    let (_t_final, line_q2) = t_after_q1.add_with_line(&q2);
    f = f.mul_by_line(&eval_line_at_p(&line_q2, &p.x, &p.y));

    f
}

/// T_LOOP_PARAM 和 T_BITS 的 pub(super) 访问器（供 multi_miller / miller_lines 使用）
pub(super) const T_LOOP_PARAM_PUB: u128 = T_LOOP_PARAM;
pub(super) const T_BITS_PUB: u32 = T_BITS;
