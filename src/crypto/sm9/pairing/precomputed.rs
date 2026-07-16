//! Miller Line 预计算与 Multi-Miller
//!
//! 包含 Miller Line 表预计算、缓存、单配对/Multi-Miller 的预计算路径。
//! 拆分自 pairing/mod.rs（Plan 21 Phase 1，铁律 2）。

use std::sync::{Arc, Mutex, OnceLock};

use crate::crypto::ec::{EcPoint, Sm9Curve};
use crate::crypto::field::Fp12;
use crate::crypto::field::montgomery::{Fp12Mont, FpMont, LineEvalMont};

use super::super::g2::EcPoint2;
use super::final_exp_mont::final_exponentiation_from_mont;
use super::frobenius;
use super::jacobian::G2Jacobian;
use super::miller_loop::{
    T_BITS_PUB, T_LOOP_PARAM_PUB, eval_line_at_p_mont, eval_mont_line_at_p_mont, line_to_mont,
};

// ═══════════════════════════════════════════════════════════════
// Miller Line 表结构
// ═══════════════════════════════════════════════════════════════

/// Miller Loop 预计算 line 表。
#[derive(Clone)]
pub(crate) struct MillerLineTable {
    pub(crate) main_mont: Vec<(LineEvalMont, Option<LineEvalMont>)>,
    pub(crate) tail1_mont: LineEvalMont,
    pub(crate) tail2_mont: LineEvalMont,
}

type MillerLineCacheKey = [u64; 16];
type MillerLineCacheStore = OnceLock<Mutex<Vec<(MillerLineCacheKey, Arc<MillerLineTable>)>>>;
const MILLER_LINE_CACHE_CAP: usize = 16;
static MILLER_LINE_CACHE: MillerLineCacheStore = OnceLock::new();

fn miller_line_cache_key(q: &EcPoint2) -> MillerLineCacheKey {
    let x = &q.x;
    let y = &q.y;
    [
        x.a.v.words[0],
        x.a.v.words[1],
        x.a.v.words[2],
        x.a.v.words[3],
        x.b.v.words[0],
        x.b.v.words[1],
        x.b.v.words[2],
        x.b.v.words[3],
        y.a.v.words[0],
        y.a.v.words[1],
        y.a.v.words[2],
        y.a.v.words[3],
        y.b.v.words[0],
        y.b.v.words[1],
        y.b.v.words[2],
        y.b.v.words[3],
    ]
}

// ═══════════════════════════════════════════════════════════════
// 预计算与缓存
// ═══════════════════════════════════════════════════════════════

pub(crate) fn precompute_miller_lines(q: &EcPoint2, curve: &Sm9Curve) -> MillerLineTable {
    let p_val = curve.p;
    let mut t = G2Jacobian::from_affine(q);
    let mut main_mont = Vec::with_capacity(T_BITS_PUB as usize);

    for i in (0..T_BITS_PUB).rev() {
        let (t2, dbl_line) = t.double_with_line();
        t = t2;

        let add_line = if (T_LOOP_PARAM_PUB >> i) & 1 == 1 {
            let (t_new, line) = t.add_with_line(q);
            t = t_new;
            Some(line)
        } else {
            None
        };
        main_mont.push((
            line_to_mont(&dbl_line, p_val),
            add_line.as_ref().map(|line| line_to_mont(line, p_val)),
        ));
    }

    let q1 = frobenius::g2_frobenius_p(q, p_val);
    let q2 = frobenius::g2_frobenius_p2_neg(q, p_val);
    let (t_after_q1, tail1) = t.add_with_line(&q1);
    let (_t_final, tail2) = t_after_q1.add_with_line(&q2);

    let tail1_mont = line_to_mont(&tail1, p_val);
    let tail2_mont = line_to_mont(&tail2, p_val);

    MillerLineTable {
        main_mont,
        tail1_mont,
        tail2_mont,
    }
}

pub(crate) fn cached_miller_lines(q: &EcPoint2, curve: &Sm9Curve) -> Arc<MillerLineTable> {
    let key = miller_line_cache_key(q);
    let cache = MILLER_LINE_CACHE.get_or_init(|| Mutex::new(Vec::new()));

    if let Ok(mut entries) = cache.lock() {
        if let Some(pos) = entries
            .iter()
            .position(|(cached_key, _)| *cached_key == key)
        {
            let (_, value) = entries.remove(pos);
            entries.insert(0, (key, Arc::clone(&value)));
            return value;
        }
    }

    let value = Arc::new(precompute_miller_lines(q, curve));

    if let Ok(mut entries) = cache.lock() {
        entries.insert(0, (key, Arc::clone(&value)));
        entries.truncate(MILLER_LINE_CACHE_CAP);
    }

    value
}

// ═══════════════════════════════════════════════════════════════
// 单配对 / Multi-Miller（预计算路径）
// ═══════════════════════════════════════════════════════════════

pub(crate) fn pairing_with_precomputed_g2(
    p: &EcPoint,
    q_lines: &MillerLineTable,
    curve: &Sm9Curve,
) -> Fp12 {
    let f = miller_loop_with_precomputed_lines_mont(q_lines, p, curve);
    final_exponentiation_from_mont(&f)
}

fn miller_loop_with_precomputed_lines_mont(
    table: &MillerLineTable,
    p: &EcPoint,
    curve: &Sm9Curve,
) -> Fp12Mont {
    let mut f = Fp12Mont::one(curve.p);
    let px_mont = FpMont::new(p.x.v, curve.p);
    let py_mont = FpMont::new(p.y.v, curve.p);

    for (dbl_line, add_line) in &table.main_mont {
        f = f.sqr();
        f = f.mul_by_line(&eval_mont_line_at_p_mont(dbl_line, &px_mont, &py_mont));
        if let Some(line) = add_line {
            f = f.mul_by_line(&eval_mont_line_at_p_mont(line, &px_mont, &py_mont));
        }
    }

    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &table.tail1_mont,
        &px_mont,
        &py_mont,
    ));
    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &table.tail2_mont,
        &px_mont,
        &py_mont,
    ));
    f
}

pub(crate) fn multi_miller_pairing_with_precomputed_second(
    p1: &EcPoint,
    q1: &EcPoint2,
    p2: &EcPoint,
    q2_lines: &MillerLineTable,
    curve: &Sm9Curve,
) -> Fp12 {
    let f = multi_miller_loop_with_precomputed_second_mont(q1, p1, q2_lines, p2, curve);
    final_exponentiation_from_mont(&f)
}

pub(crate) fn multi_miller_pairing_with_precomputed_lines(
    p1: &EcPoint,
    q1_lines: &MillerLineTable,
    p2: &EcPoint,
    q2_lines: &MillerLineTable,
    curve: &Sm9Curve,
) -> Fp12 {
    let f = multi_miller_loop_with_precomputed_lines_mont(q1_lines, p1, q2_lines, p2, curve);
    final_exponentiation_from_mont(&f)
}

fn multi_miller_loop_with_precomputed_second_mont(
    q1: &EcPoint2,
    p1: &EcPoint,
    q2_lines: &MillerLineTable,
    p2: &EcPoint,
    curve: &Sm9Curve,
) -> Fp12Mont {
    let mut t1 = G2Jacobian::from_affine(q1);
    let mut f = Fp12Mont::one(curve.p);
    let p2x_mont = FpMont::new(p2.x.v, curve.p);
    let p2y_mont = FpMont::new(p2.y.v, curve.p);

    for (i, (dbl2, add2)) in (0..T_BITS_PUB).rev().zip(q2_lines.main_mont.iter()) {
        f = f.sqr();

        let (t, line) = t1.double_with_line();
        t1 = t;
        f = f.mul_by_line(&eval_line_at_p_mont(&line, &p1.x, &p1.y, curve.p));
        f = f.mul_by_line(&eval_mont_line_at_p_mont(dbl2, &p2x_mont, &p2y_mont));

        if (T_LOOP_PARAM_PUB >> i) & 1 == 1 {
            let (t, line) = t1.add_with_line(q1);
            t1 = t;
            f = f.mul_by_line(&eval_line_at_p_mont(&line, &p1.x, &p1.y, curve.p));
            if let Some(line2) = add2 {
                f = f.mul_by_line(&eval_mont_line_at_p_mont(line2, &p2x_mont, &p2y_mont));
            }
        }
    }

    let q1_f1 = frobenius::g2_frobenius_p(q1, curve.p);
    let q1_f2 = frobenius::g2_frobenius_p2_neg(q1, curve.p);
    let (t1a, line) = t1.add_with_line(&q1_f1);
    f = f.mul_by_line(&eval_line_at_p_mont(&line, &p1.x, &p1.y, curve.p));
    let (_t1_final, line) = t1a.add_with_line(&q1_f2);
    f = f.mul_by_line(&eval_line_at_p_mont(&line, &p1.x, &p1.y, curve.p));

    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &q2_lines.tail1_mont,
        &p2x_mont,
        &p2y_mont,
    ));
    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &q2_lines.tail2_mont,
        &p2x_mont,
        &p2y_mont,
    ));
    f
}

fn multi_miller_loop_with_precomputed_lines_mont(
    q1_lines: &MillerLineTable,
    p1: &EcPoint,
    q2_lines: &MillerLineTable,
    p2: &EcPoint,
    curve: &Sm9Curve,
) -> Fp12Mont {
    let mut f = Fp12Mont::one(curve.p);
    let p1x_mont = FpMont::new(p1.x.v, curve.p);
    let p1y_mont = FpMont::new(p1.y.v, curve.p);
    let p2x_mont = FpMont::new(p2.x.v, curve.p);
    let p2y_mont = FpMont::new(p2.y.v, curve.p);

    for ((dbl1, add1), (dbl2, add2)) in q1_lines.main_mont.iter().zip(q2_lines.main_mont.iter()) {
        f = f.sqr();
        f = f.mul_by_line(&eval_mont_line_at_p_mont(dbl1, &p1x_mont, &p1y_mont));
        f = f.mul_by_line(&eval_mont_line_at_p_mont(dbl2, &p2x_mont, &p2y_mont));

        if let Some(line1) = add1 {
            f = f.mul_by_line(&eval_mont_line_at_p_mont(line1, &p1x_mont, &p1y_mont));
        }
        if let Some(line2) = add2 {
            f = f.mul_by_line(&eval_mont_line_at_p_mont(line2, &p2x_mont, &p2y_mont));
        }
    }

    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &q1_lines.tail1_mont,
        &p1x_mont,
        &p1y_mont,
    ));
    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &q1_lines.tail2_mont,
        &p1x_mont,
        &p1y_mont,
    ));
    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &q2_lines.tail1_mont,
        &p2x_mont,
        &p2y_mont,
    ));
    f = f.mul_by_line(&eval_mont_line_at_p_mont(
        &q2_lines.tail2_mont,
        &p2x_mont,
        &p2y_mont,
    ));
    f
}
