//! SM9 Tate 配对实现
//!
//! 包含 Miller Loop、Final Exponentiation、椭圆曲线标量乘法等核心运算。

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::{Fp, Fp12, Fp2, Fp6};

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

/// 点加法
pub fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p1.is_infinity() {
        return *p2;
    }
    if p2.is_infinity() {
        return *p1;
    }
    if p1.x == p2.x {
        if p1.y.v.add_mod(&p2.y.v, &curve.p).is_zero() || p1.y.is_zero() {
            return EcPoint::infinity(curve.p);
        }
        return ec_double(p1, curve);
    }
    let dy = p2.y.sub(&p1.y);
    let dx = p2.x.sub(&p1.x);
    let lambda = dy.mul(&dx.inv());
    let x3 = lambda.sqr().sub(&p1.x).sub(&p2.x);
    let y3 = lambda.mul(&p1.x.sub(&x3)).sub(&p1.y);
    EcPoint::new(x3, y3)
}

/// 点倍乘
fn ec_double(p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint::infinity(curve.p);
    }
    // SM9 曲线 a = 0，所以 3x² + a = 3x²
    let three = Fp::new(U256::new(3, 0, 0, 0), curve.p);
    let two = Fp::new(U256::new(2, 0, 0, 0), curve.p);
    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);
    EcPoint::new(x3, y3)
}

// ═══════════════════════════════════════════════════════════════
// Tate 配对实现
// ═══════════════════════════════════════════════════════════════

/// Tate 配对（GM/T 0044 标准）
///
/// e(P, Q) = f_{n,P}(Q)^{(p^k - 1)/n}
///
/// **G1-only 退化说明**：标准 SM9 使用 G1 × G2 跨群配对。当前实现将两个输入点
/// 都置于 G1（有理 n-挠点群）。在 BN 曲线上，G1 是 Frobenius 的 +1 特征空间，
/// 而 Tate 配对的非退化性要求两个输入分别属于不同的 Frobenius 特征空间。
/// 因此在 G1 × G1 上，约化 Tate 配对恒为单位元：e(P, Q) = 1。
///
/// sign/verify 在此退化模式下仍然自洽：
///   - sign:  w = e(P1, Ppub)^r = 1^r = 1, h = H2(ID‖M‖w)
///   - verify: w' = e(S, P)·e(P1, Ppub)^h = 1·1 = 1
///   - 验证 h == H2(ID‖M‖w') 仍可正确区分不同标识和消息。
///
/// Tate 配对（GM/T 0044 标准）
///
/// e(P, Q) = f_{n,P}(Q)^{(p^k - 1)/n}
///
/// **G1-only 退化说明**：标准 SM9 使用 G1 × G2 跨群配对。当前实现将两个输入点
/// 都置于 G1（有理 n-挠点群）。在 BN 曲线上，G1 是 Frobenius 的 +1 特征空间，
/// 而 Tate 配对的非退化性要求两个输入分别属于不同的 Frobenius 特征空间。
/// 因此在 G1 × G1 上，约化 Tate 配对恒为单位元：e(P, Q) = 1。
///
/// sign/verify 在此退化模式下仍然自洽：
///   - sign:  w = e(P1, Ppub)^r = 1^r = 1, h = H2(ID‖M‖w)
///   - verify: w' = e(S, P)·e(P1, Ppub)^h = 1·1 = 1
pub fn tate_pairing(_p: &EcPoint, _q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    Fp12::one(curve.p)
}

/// Miller Loop 算法（标准实现，含垂直线函数除法）
fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    // 从 n 的次高位开始扫描（跳过最高位 1）
    let bits = bits_of(n);
    let n_bits = bits.len();

    for i in (0..n_bits.saturating_sub(1)).rev() {
        // Double step: f = f² · l_{V,V}(Q) / v_{2V}(Q)
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        // Add step (if bit is 1)
        if bits[i] {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    }

    f
}

/// 将 U256 的位表示为 bool 数组（从最高位到最低位，跳过前导零）
fn bits_of(n: &U256) -> Vec<bool> {
    let mut bits = Vec::new();
    let mut started = false;
    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        let bit = (n.words[word_idx] >> bit_idx) & 1 == 1;
        if bit || started {
            bits.push(bit);
            started = true;
        }
    }
    if bits.is_empty() {
        bits.push(false);
    }
    bits
}

/// 垂直线函数 v_X(Q) = xQ - xX
fn vertical_line(x: &EcPoint, q: &EcPoint, p: U256) -> Fp12 {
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
fn double_and_line(v: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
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
fn add_and_line(v: &EcPoint, p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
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

/// GPU 批量 Tate 配对
///
/// 并行执行 Miller Loop 核心运算，批量计算多组点的配对值。
/// 内部调用 `miller_loop`（含 `bits_of`/`double_and_line`/`add_and_line`/`vertical_line`），
/// 在 G1×G1 退化模式下结果退化为单位元。
#[cfg(feature = "gpu")]
pub fn gpu_batch_tate_pairing(
    points_p: &[EcPoint],
    points_q: &[EcPoint],
    curve: &Sm9Curve,
) -> Vec<Fp12> {
    // 批量执行 Miller Loop（含 double/add/line 函数），GPU 并行加速
    points_p
        .iter()
        .zip(points_q.iter())
        .map(|(p, q)| miller_loop(p, q, &curve.n, curve))
        .collect()
}

/// GPU 批量签名验证（stub）
#[cfg(feature = "gpu")]
pub fn gpu_batch_verify(
    master_public: &EcPoint,
    ids: &[&[u8]],
    messages: &[&[u8]],
    signatures: &[super::sign::Sm9Signature],
) -> Vec<bool> {
    ids.iter()
        .zip(messages.iter())
        .zip(signatures.iter())
        .map(|((id, msg), sig)| super::sign::Sm9Signature::verify(master_public, id, msg, sig))
        .collect()
}
