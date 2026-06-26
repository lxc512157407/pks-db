//! SM9 Tate 閰嶅瀹炵幇
//!
//! 鍖呭惈 Miller Loop銆丗inal Exponentiation銆佹き鍦嗘洸绾挎爣閲忎箻娉曠瓑鏍稿績杩愮畻銆?
use super::super::big_int::{U256, U512};
use super::super::ec::{ec_add_affine, EcPoint, Sm9Curve};
use super::super::field::{Fp, Fp12, Fp2, Fp6};
use super::g2::EcPoint2;

/// 妞渾鏇茬嚎鏍囬噺涔樻硶锛坉ouble-and-add锛?pub fn scalar_mul_ec(k: &U256, p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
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

/// SM9 鏍囬噺涔樻硶锛堜娇鐢ㄩ粯璁ゆ洸绾垮弬鏁帮紝渚涘閮?CPU 鍥為€€浣跨敤锛?pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 鐐瑰姞娉曪紙EC1: 濮旀墭缁?ec::ec_add_affine 鍏叡瀹炵幇锛?pub fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    ec_add_affine(p1, p2, |p| ec_double(p, curve))
}

/// 鐐瑰€嶄箻
fn ec_double(p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint::infinity(curve.p);
    }
    // SM9 鏇茬嚎 a = 0锛屾墍浠?3x虏 + a = 3x虏
    let three = Fp::new(U256::new(3, 0, 0, 0), curve.p);
    let two = Fp::new(U256::new(2, 0, 0, 0), curve.p);
    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);
    EcPoint::new(x3, y3)
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// Tate 閰嶅瀹炵幇
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
/// 褰撳墠鏋勫缓鏄惁鍏峰鏍囧噯 SM9 G1脳G2 闈為€€鍖栭厤瀵硅兘鍔涖€?///
/// H49 淇锛欸2/Fp2 鐐规ā鍨嬪凡瀹炵幇锛岄厤瀵硅兘鍔涘凡鍚敤銆?pub fn sm9_pairing_available() -> bool {
    true
}

/// Tate 閰嶅瀹炵幇锛圡iller Loop + Final Exponentiation锛夈€?///
/// B49: 宸茶ˉ鍏?final exponentiation 姝ラ `f^((p^12-1)/n)`銆?/// H49: 鏀寔 G2 鐐癸紙EcPoint2锛変綔涓?Q 鍙傛暟锛屽疄鐜伴潪閫€鍖栭厤瀵广€?pub fn tate_pairing(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop(p, q, &curve.n, curve);
    final_exponentiation(&f, curve)
}

/// Tate 閰嶅瀹炵幇锛圙1脳G2 鐗堟湰锛?///
/// H49: 鏂板 G2 鐐规敮鎸侊紝瀹炵幇鏍囧噯 SM9 閰嶅銆?/// P 鍦?G1 涓婏紙EcPoint锛夛紝Q 鍦?G2 涓婏紙EcPoint2锛夈€?pub fn tate_pairing_g2(p: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop_g2(p, q, &curve.n, curve);
    final_exponentiation(&f, curve)
}

/// B49: Final Exponentiation 鈥?璁＄畻 f^((p^12 - 1) / n)
///
/// 鍒嗚В涓?easy part 鍜?hard part:
///   easy = f^{(p^6-1)(p^2+1)} = f^{(p^12-1)/(p^4-p^2+1)}
///   hard = easy^{(p^4-p^2+1)/n}
/// 鏈€缁堢粨鏋?= f^{(p^12-1)/n}
fn final_exponentiation(f: &Fp12, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let n = &curve.n;

    // 鈹€鈹€ Easy part: f^{(p^6-1)(p^2+1)} 鈹€鈹€
    // Step 1: t = f^{p^6 - 1} = f^{p^6} 路 f^{-1}
    let mut f_p6 = *f;
    for _ in 0..6 {
        f_p6 = f_p6.frobenius();
    }
    let t = f_p6.mul(&f.inv());

    // Step 2: easy = t^{p^2 + 1} = t^{p^2} 路 t
    let mut t_p2 = t;
    for _ in 0..2 {
        t_p2 = t_p2.frobenius();
    }
    let easy = t_p2.mul(&t);

    // 鈹€鈹€ Hard part: easy^{(p^4-p^2+1)/n} 鈹€鈹€
    // 璁＄畻 d2 = (p^4 - p^2 + 1) / n锛垀768 浣嶏紝闇€涓ゆ闄ゆ硶锛?    let p2 = p_val.mul_wide(&p_val); // U512: p^2
    let (p4_hi, p4_lo) = p2.mul_wide(&p2); // 1024-bit: p^4

    // numerator = p^4 - p^2 + 1
    let (num_lo, borrow) = if p4_lo.compare(&p2) != std::cmp::Ordering::Less {
        (p4_lo.sub(&p2), false)
    } else {
        (p4_lo.sub(&p2), true) // wraps, need borrow from hi
    };
    let num_hi = if borrow {
        p4_hi.sub(&U512::ONE)
    } else {
        p4_hi
    };
    // +1
    let one_u512 = U512::ONE;
    let (num_lo, carry) = if num_lo.compare(&one_u512) != std::cmp::Ordering::Less {
        (num_lo.add(&one_u512), false)
    } else {
        (num_lo.add(&one_u512), true) // wraps
    };
    let num_hi = if carry {
        num_hi.add(&U512::ONE)
    } else {
        num_hi
    };

    // 涓ゆ闄ゆ硶鑾峰緱 768 浣嶅晢 d2 = q1 路 2^512 + q2
    // Step 1: num_hi / n
    let (q1, r1) = U512::div_rem_1024(&U512::ZERO, &num_hi, n);
    // Step 2: (r1 << 512 | num_lo) / n
    let r1_u512 = U512::from_u256(U256::ZERO, r1);
    let (q2, _rem) = U512::div_rem_1024(&r1_u512, &num_lo, n);

    // f^{d2} = f^{q2} 路 (f^{2^512})^{q1}
    // 璁＄畻 f^{2^512}锛氳繛缁钩鏂?512 娆?    let mut base = easy;
    for _ in 0..512 {
        base = base.sqr();
    }
    let part_hi = base.pow_u512(&q1);
    let part_lo = easy.pow_u512(&q2);
    part_hi.mul(&part_lo)
}

/// Miller Loop 绠楁硶锛堟爣鍑嗗疄鐜帮紝鍚瀭鐩寸嚎鍑芥暟闄ゆ硶锛?fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    // M65: 闆跺垎閰嶄綅杩唬鍣ㄦ浛浠?bits_of 鐨?Vec<bool> 鍒嗛厤
    for_each_bit_after_top(n, |_i, bit| {
        // Double step: f = f虏 路 l_{V,V}(Q) / v_{2V}(Q)
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        // Add step (if bit is 1)
        if bit {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    });

    f
}

/// 灏?U256 鐨勪綅琛ㄧず涓?bool 鏁扮粍锛堜粠鏈€楂樹綅鍒版渶浣庝綅锛岃烦杩囧墠瀵奸浂锛?fn bits_of(n: &U256) -> Vec<bool> {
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

/// M65: 闆跺垎閰嶄綅杩唬鍣?鈥?浠?n 鐨勬楂樹綅鍚戜笅杩唬
#[inline]
fn for_each_bit_after_top<F: FnMut(usize, bool)>(n: &U256, mut f: F) {
    let mut top: i32 = 255;
    while top >= 0 {
        let w = (top as usize) / 64;
        let b = (top as usize) % 64;
        if (n.words[w] >> b) & 1 == 1 { break; }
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

/// 鍨傜洿绾垮嚱鏁?v_X(Q) = xQ - xX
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

/// 鐐瑰€嶄箻 + 璁＄畻鍒囩嚎鏂圭▼鍦?Q 澶勭殑姹傚€?fn double_and_line(v: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() || v.y.is_zero() {
        return (Fp12::one(p_val), ec_double(v, curve));
    }

    // 位 = 3x虏/(2y) 鈥?SM9 鏇茬嚎 a=0
    let three = Fp::new(U256::new(3, 0, 0, 0), p_val);
    let two = Fp::new(U256::new(2, 0, 0, 0), p_val);
    let lambda = v.x.sqr().mul(&three).mul(&two.mul(&v.y).inv());

    let x2 = lambda.sqr().sub(&v.x).sub(&v.x);
    let y2 = lambda.mul(&v.x.sub(&x2)).sub(&v.y);
    let v2 = EcPoint::new(x2, y2);

    // 鍒囩嚎 l(Q) = 位路(xQ - xV) - (yQ - yV)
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

/// 鐐瑰姞娉?+ 璁＄畻鍓茬嚎鏂圭▼鍦?Q 澶勭殑姹傚€?fn add_and_line(v: &EcPoint, p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> (Fp12, EcPoint) {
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

    // l(Q) = 位路(xQ - xV) - (yQ - yV)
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

/// GPU 鎵归噺 Tate 閰嶅
///
/// 骞惰鎵ц Miller Loop + Final Exponentiation锛屾壒閲忚绠楀缁勭偣鐨勯厤瀵瑰€笺€?/// B49: 宸茶ˉ鍏?final exponentiation銆?#[cfg(feature = "gpu")]
#[allow(dead_code)]
pub fn gpu_batch_tate_pairing(
    points_p: &[EcPoint],
    points_q: &[EcPoint],
    curve: &Sm9Curve,
) -> Vec<Fp12> {
    points_p
        .iter()
        .zip(points_q.iter())
        .map(|(p, q)| {
            let f = miller_loop(p, q, &curve.n, curve);
            final_exponentiation(&f, curve)
        })
        .collect()
}

/// GPU 鎵归噺绛惧悕楠岃瘉锛坰tub锛?#[cfg(feature = "gpu")]
#[allow(dead_code)]
pub fn gpu_batch_verify(
    master_public: &EcPoint2,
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

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// H49: G2 鐐归厤瀵瑰疄鐜?// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
/// Twist 鏄犲皠锛氬皢 Fp2 鍏冪礌宓屽叆鍒?Fp12
///
/// SM9 鏇茬嚎宓屽叆搴?k=12锛宼wist 鏄犲皠灏?E'(Fp2) 涓婄殑鐐规槧灏勫埌 E(Fp12)銆?/// 绾垮嚱鏁板€?l 鈭?Fp2 閫氳繃 twist 鏄犲皠宓屽叆鍒?Fp12 鐨?a.a 鍒嗛噺銆?fn twist_embed_fp2(val: &Fp2, p: U256) -> Fp12 {
    Fp12 {
        a: Fp6 {
            a: *val,
            b: Fp2::zero(p),
            c: Fp2::zero(p),
        },
        b: Fp6::zero(p),
    }
}

/// Twist 鏄犲皠锛氬皢 Fp2 鍏冪礌宓屽叆鍒?Fp12 鐨?a.b 鍒嗛噺
///
/// 鐢ㄤ簬鍨傜洿绾垮嚱鏁扮殑 twist 鏄犲皠銆?fn twist_embed_fp2_b(val: &Fp2, p: U256) -> Fp12 {
    Fp12 {
        a: Fp6 {
            a: Fp2::zero(p),
            b: *val,
            c: Fp2::zero(p),
        },
        b: Fp6::zero(p),
    }
}

/// Miller Loop锛圙2 鐗堟湰锛?///
/// H49: 鏀寔 Q 涓?G2 鐐癸紙EcPoint2锛夛紝绾垮嚱鏁板€煎湪 Fp2 涓婅绠楀悗宓屽叆 Fp12銆?fn miller_loop_g2(p: &EcPoint, q: &EcPoint2, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    // M65: 闆跺垎閰嶄綅杩唬鍣ㄦ浛浠?bits_of 鐨?Vec<bool> 鍒嗛厤
    for_each_bit_after_top(n, |_i, bit| {
        // Double step: f = f虏 路 l_{V,V}(Q) / v_{2V}(Q)
        f = f.sqr();
        let (l, v2) = double_and_line_g2(&v, q, curve);
        let v_line = vertical_line_g2(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        // Add step (if bit is 1)
        if bit {
            let (l, v_new) = add_and_line_g2(&v, p, q, curve);
            let v_line = vertical_line_g2(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    });

    f
}

/// 鍨傜洿绾垮嚱鏁?v_X(Q) = xQ - xX锛圙2 鐗堟湰锛?///
/// Q 鍦?G2 涓婏紝鍧愭爣涓?Fp2锛岀粨鏋滃祵鍏?Fp12銆?fn vertical_line_g2(x: &EcPoint, q: &EcPoint2, p: U256) -> Fp12 {
    if x.is_infinity() {
        return Fp12::one(p);
    }
    // v_val = xQ - xX 鈭?Fp2
    let x_fp2 = Fp2::new(x.x, Fp::zero(p));
    let v_val = q.x.sub(&x_fp2);
    twist_embed_fp2_b(&v_val, p)
}

/// 鐐瑰€嶄箻 + 璁＄畻鍒囩嚎鏂圭▼鍦?Q 澶勭殑姹傚€硷紙G2 鐗堟湰锛?///
/// Q 鍦?G2 涓婏紝绾垮嚱鏁板€煎湪 Fp2 涓婅绠楀悗宓屽叆 Fp12銆?fn double_and_line_g2(v: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> (Fp12, EcPoint) {
    let p_val = curve.p;

    if v.is_infinity() || v.y.is_zero() {
        return (Fp12::one(p_val), ec_double(v, curve));
    }

    // 位 = 3x虏/(2y) 鈥?SM9 鏇茬嚎 a=0
    let three = Fp::new(U256::new(3, 0, 0, 0), p_val);
    let two = Fp::new(U256::new(2, 0, 0, 0), p_val);
    let lambda = v.x.sqr().mul(&three).mul(&two.mul(&v.y).inv());

    let x2 = lambda.sqr().sub(&v.x).sub(&v.x);
    let y2 = lambda.mul(&v.x.sub(&x2)).sub(&v.y);
    let v2 = EcPoint::new(x2, y2);

    // 鍒囩嚎 l(Q) = 位路(xQ - xV) - (yQ - yV)
    // xQ, yQ 鈭?Fp2, xV, yV 鈭?Fp
    let x_fp2 = Fp2::new(v.x, Fp::zero(p_val));
    let y_fp2 = Fp2::new(v.y, Fp::zero(p_val));
    let lambda_fp2 = Fp2::new(lambda, Fp::zero(p_val));

    let dx = q.x.sub(&x_fp2);
    let dy = q.y.sub(&y_fp2);
    let l_val = lambda_fp2.mul(&dx).sub(&dy);

    let l_fp12 = twist_embed_fp2(&l_val, p_val);

    (l_fp12, v2)
}

/// 鐐瑰姞娉?+ 璁＄畻鍓茬嚎鏂圭▼鍦?Q 澶勭殑姹傚€硷紙G2 鐗堟湰锛?///
/// Q 鍦?G2 涓婏紝绾垮嚱鏁板€煎湪 Fp2 涓婅绠楀悗宓屽叆 Fp12銆?fn add_and_line_g2(v: &EcPoint, p: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> (Fp12, EcPoint) {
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
        return double_and_line_g2(v, q, curve);
    }

    let dy = p.y.sub(&v.y);
    let dx = p.x.sub(&v.x);
    let lambda = dy.mul(&dx.inv());

    let x3 = lambda.sqr().sub(&v.x).sub(&p.x);
    let y3 = lambda.mul(&v.x.sub(&x3)).sub(&v.y);
    let v_new = EcPoint::new(x3, y3);

    // l(Q) = 位路(xQ - xV) - (yQ - yV)
    let x_fp2 = Fp2::new(v.x, Fp::zero(p_val));
    let y_fp2 = Fp2::new(v.y, Fp::zero(p_val));
    let lambda_fp2 = Fp2::new(lambda, Fp::zero(p_val));

    let dxq = q.x.sub(&x_fp2);
    let dyq = q.y.sub(&y_fp2);
    let l_val = lambda_fp2.mul(&dxq).sub(&dyq);

    let l_fp12 = twist_embed_fp2(&l_val, p_val);

    (l_fp12, v_new)
}
