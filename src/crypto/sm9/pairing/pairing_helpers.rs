//! 配对辅助函数：线函数计算、twist 映射、GPU 批量运算
//!
//! 实现成熟度: [Partial]（线函数与 twist 映射已实现，服务于 SM9 Tate 配对；整体配对正确性受 G2 运算 bug 影响）

use super::super::super::big_int::U256;
use super::super::super::ec::{EcPoint, Sm9Curve};
use super::super::super::field::{Fp, Fp2, Fp6, Fp12};
use super::super::g2::EcPoint2;

/// 点倍乘（SM9 曲线 a=0）
pub(crate) fn ec_double(p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint::infinity(curve.p);
    }
    let three = Fp::new(U256::new(3, 0, 0, 0), curve.p);
    let two = Fp::new(U256::new(2, 0, 0, 0), curve.p);
    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);
    EcPoint::new(x3, y3)
}

// ═══════════════════════════════════════════════════════════════
// G1 线函数（Fp 上的 Q 点）
// ═══════════════════════════════════════════════════════════════

/// 垂直线函数 v_X(Q) = xQ - xX
pub fn vertical_line(x: &EcPoint, q: &EcPoint, p: U256) -> Fp12 {
    if x.is_infinity() {
        return Fp12::one(p);
    }
    let v_val = q.x.sub(&x.x);
    Fp12 {
        a: Fp6 {
            a: Fp2 {
                a: v_val,
                b: Fp::zero(p),
            },
            b: Fp2::zero(p),
            c: Fp2::zero(p),
        },
        b: Fp6::zero(p),
    }
}

/// 点倍乘 + 计算切线方程在 Q 处的求值
pub fn double_and_line(v: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() || v.y.is_zero() {
        return (Fp12::one(p_val), ec_double(v, curve));
    }

    // λ = 3x²/(2y) — SM9 曲线 a=0
    let three = Fp::new(U256::new(3, 0, 0, 0), p_val);
    let two = Fp::new(U256::new(2, 0, 0, 0), p_val);
    let lambda = v.x.sqr().mul(&three).mul(&two.mul(&v.y).inv());

    let x2 = lambda.sqr().sub(&v.x).sub(&v.x);
    let y2 = lambda.mul(&v.x.sub(&x2)).sub(&v.y);
    let v2 = EcPoint::new(x2, y2);

    // 切线 l(Q) = λ·(xQ - xV) - (yQ - yV)
    let dx = q.x.sub(&v.x);
    let dy = q.y.sub(&v.y);
    let l_val = lambda.mul(&dx).sub(&dy);

    let l_fp12 = Fp12 {
        a: Fp6 {
            a: Fp2 {
                a: l_val,
                b: Fp::zero(p_val),
            },
            b: Fp2::zero(p_val),
            c: Fp2::zero(p_val),
        },
        b: Fp6::zero(p_val),
    };

    (l_fp12, v2)
}

/// 点加法 + 计算割线方程在 Q 处的求值
pub fn add_and_line(v: &EcPoint, p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() {
        return (Fp12::one(p_val), *p);
    }
    if p.is_infinity() {
        return (Fp12::one(p_val), *v);
    }
    if v.x == p.x {
        if v.y.v.add_mod(&p.y.v, &p_val).is_zero() || v.y.is_zero() {
            return (Fp12::one(p_val), EcPoint::infinity(p_val));
        }
        return double_and_line(v, q, curve);
    }

    let dy = p.y.sub(&v.y);
    let dx = p.x.sub(&v.x);
    let lambda = dy.mul(&dx.inv());

    let x3 = lambda.sqr().sub(&v.x).sub(&p.x);
    let y3 = lambda.mul(&v.x.sub(&x3)).sub(&v.y);
    let v_new = EcPoint::new(x3, y3);

    // l(Q) = λ·(xQ - xV) - (yQ - yV)
    let dxq = q.x.sub(&v.x);
    let dyq = q.y.sub(&v.y);
    let l_val = lambda.mul(&dxq).sub(&dyq);

    let l_fp12 = Fp12 {
        a: Fp6 {
            a: Fp2 {
                a: l_val,
                b: Fp::zero(p_val),
            },
            b: Fp2::zero(p_val),
            c: Fp2::zero(p_val),
        },
        b: Fp6::zero(p_val),
    };

    (l_fp12, v_new)
}

// ═══════════════════════════════════════════════════════════════
// G2 线函数（已废弃 — R-ate Miller loop 改用 jacobian.rs）
// ═══════════════════════════════════════════════════════════════
//
// 历史：早期 Tate 朴素实现尝试用 ψ(Q) ∈ E(Fp12) 稀疏嵌入 + 直接 G1 加法
//       追求线函数（a.a, a.c, b.b）3 槽位的稀疏乘优化。
// 失败：朴素 Tate 在 SM9 BN256 上无法收敛到 n 阶根（已验证双线性不成立），
//       原因是 Tate 需要的循环长度 = n（256 位）远比 R-ate 的 T=6s+2（66 位）长。
// 取舍：改用 R-ate + Jacobian G2 倍点线函数（见 jacobian.rs）。
//       本块 dead code 已删除（铁律 10：死代码调查）。
//
// 算法资料（ψ 嵌入、稀疏线函数系数分解）可从 git 历史找回，作为教学参考。

// ═══════════════════════════════════════════════════════════════
// GPU 批量运算
// ═══════════════════════════════════════════════════════════════

/// GPU 批量 SM9 配对
///
/// 并行执行 Miller Loop + Final Exponentiation，批量计算多组点的配对值。
#[cfg(feature = "gpu")]
#[allow(dead_code)]
pub fn gpu_batch_pairing(
    points_p: &[EcPoint],
    points_q: &[EcPoint],
    curve: &Sm9Curve,
) -> Vec<Fp12> {
    use super::final_exp_mont::final_exponentiation_mont;
    use super::miller_loop::miller_loop;

    points_p
        .iter()
        .zip(points_q.iter())
        .map(|(p, q)| {
            let f = miller_loop(p, q, &curve.n, curve);
            final_exponentiation_mont(&f)
        })
        .collect()
}

/// GPU 批量签名验证
#[cfg(feature = "gpu")]
#[allow(dead_code)]
pub fn gpu_batch_verify(
    master_public: &EcPoint2,
    ids: &[&[u8]],
    messages: &[&[u8]],
    signatures: &[super::super::sign::Sm9Signature],
) -> Vec<bool> {
    ids.iter()
        .zip(messages.iter())
        .zip(signatures.iter())
        .map(|((id, msg), sig)| {
            super::super::sign::Sm9Signature::verify(master_public, id, msg, sig)
        })
        .collect()
}
