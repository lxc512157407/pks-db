/// 鏈夐檺鍩熻繍绠?鈥?鐢ㄤ簬 SM2/SM9
///
/// - Fp锛氱礌鏁板煙锛圫M2/SM9 鍏辩敤锛?/// - Fp2锛氫簩娆℃墿鍩燂紙SM9 閰嶅闇€瑕侊級
/// - Fp4锛氬洓娆℃墿鍩燂紙SM9 閰嶅闇€瑕侊級
/// - Fp12锛氬崄浜屾鎵╁煙锛圫M9 Tate 閰嶅鐨勭洰鏍囧煙锛?///
/// 鎵€鏈夎繍绠楀鐢?big_int::U256 鐨勬ā杩愮畻

use super::big_int::{U256, U512};

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// Fp 鈥?绱犳暟鍩?GF(p)
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
/// 绱犳暟鍩熷厓绱狅紙SM2/SM9 鍏辩敤锛?#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp {
    pub v: U256,
    pub p: U256,
}

impl Fp {
    pub fn new(v: U256, p: U256) -> Self {
        Self { v, p }
    }

    pub fn zero(p: U256) -> Self {
        Self { v: U256::ZERO, p }
    }

    pub fn one(p: U256) -> Self {
        Self { v: U256::ONE, p }
    }

    pub fn is_zero(&self) -> bool {
        self.v.is_zero()
    }

    pub fn add(&self, other: &Self) -> Self {
        Self { v: self.v.add_mod(&other.v, &self.p), p: self.p }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self { v: self.v.sub_mod(&other.v, &self.p), p: self.p }
    }

    pub fn mul(&self, other: &Self) -> Self {
        Self { v: self.v.mul_mod(&other.v, &self.p), p: self.p }
    }

    pub fn sqr(&self) -> Self {
        Self { v: self.v.sqr_mod(&self.p), p: self.p }
    }

    pub fn inv(&self) -> Self {
        Self { v: self.v.inv_mod(&self.p), p: self.p }
    }

    pub fn neg(&self) -> Self {
        if self.is_zero() {
            *self
        } else {
            Self { v: self.p.sub_mod256(&self.v), p: self.p }
        }
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// Fp2 鈥?浜屾鎵╁煙 GF(p^2)锛屽厓绱犲舰寮?a + b路i锛宨虏 = -1
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp2 {
    pub a: Fp, // 瀹為儴
    pub b: Fp, // 铏氶儴
}

impl Fp2 {
    pub fn new(a: Fp, b: Fp) -> Self {
        Self { a, b }
    }

    pub fn zero(p: U256) -> Self {
        Self { a: Fp::zero(p), b: Fp::zero(p) }
    }

    pub fn one(p: U256) -> Self {
        Self { a: Fp::one(p), b: Fp::zero(p) }
    }

    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero()
    }

    // (a + bi) + (c + di) = (a+c) + (b+d)i
    pub fn add(&self, other: &Self) -> Self {
        Self { a: self.a.add(&other.a), b: self.b.add(&other.b) }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self { a: self.a.sub(&other.a), b: self.b.sub(&other.b) }
    }

    // (a + bi)(c + di) = (ac - bd) + (ad + bc)i
    // 鍥犱负 i虏 = -1
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        Self {
            a: ac.sub(&bd),      // ac - bd
            b: ad.add(&bc),      // ad + bc
        }
    }

    // (a + bi)虏 = (a虏 - b虏) + 2abi
    pub fn sqr(&self) -> Self {
        let ab = self.a.mul(&self.b);
        let a2_b2 = self.a.sqr().sub(&self.b.sqr());
        Self {
            a: a2_b2,
            b: ab.add(&ab), // 2ab
        }
    }

    pub fn neg(&self) -> Self {
        Self { a: self.a.neg(), b: self.b.neg() }
    }

    // (a + bi)^(-1) = (a - bi) / (a虏 + b虏)
    pub fn inv(&self) -> Self {
        let norm_inv = self.a.sqr().add(&self.b.sqr()).inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// Fp4 鈥?鍥涙鎵╁煙 GF(p^4)锛屽厓绱犲舰寮?a + b路v锛寁虏 = i锛堝嵆 v虏 = -1 鐨勫钩鏂规牴锛?// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp4 {
    pub a: Fp2, // 瀹為儴
    pub b: Fp2, // 铏氶儴
}

impl Fp4 {
    pub fn zero(p: U256) -> Self {
        Self { a: Fp2::zero(p), b: Fp2::zero(p) }
    }

    pub fn one(p: U256) -> Self {
        Self { a: Fp2::one(p), b: Fp2::zero(p) }
    }

    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero()
    }

    pub fn add(&self, other: &Self) -> Self {
        Self { a: self.a.add(&other.a), b: self.b.add(&other.b) }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self { a: self.a.sub(&other.a), b: self.b.sub(&other.b) }
    }

    // (a + bv)(c + dv) = (ac + bd路v虏) + (ad + bc)v
    // v虏 = i (Fp2 涓殑 i)
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        // bd * v虏 = bd * i 鈫?(bd.b, bd.a) 鐨勫舰寮忥紙涔樹互 i = (0,1)锛?        let bd_times_i = Fp2::new(bd.b.neg(), bd.a);
        Self {
            a: ac.add(&bd_times_i),
            b: ad.add(&bc),
        }
    }

    pub fn neg(&self) -> Self {
        Self { a: self.a.neg(), b: self.b.neg() }
    }

    pub fn inv(&self) -> Self {
        // (a + bv)^(-1) = (a - bv) / (a虏 - b虏路v虏)
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        let b2_times_i = Fp2::new(b2.b.neg(), b2.a);
        let norm = a2.sub(&b2_times_i);
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// Fp12 鈥?鍗佷簩娆℃墿鍩?GF(p^12)锛孴ate 閰嶅鐨勭洰鏍囧煙
// 鍏冪礌褰㈠紡 a + b路w锛寃虏 = v锛堝嵆 w鈦?= i锛?// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12 {
    pub a: Fp6, // 瀹為儴
    pub b: Fp6, // 铏氶儴
}

/// Fp6 = Fp2[v]/(v鲁 - i)锛屽厓绱犲舰寮?a + b路v + c路v虏
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp6 {
    pub a: Fp2,
    pub b: Fp2,
    pub c: Fp2,
}

impl Fp6 {
    pub fn zero(p: U256) -> Self {
        Self { a: Fp2::zero(p), b: Fp2::zero(p), c: Fp2::zero(p) }
    }

    pub fn one(p: U256) -> Self {
        Self { a: Fp2::one(p), b: Fp2::zero(p), c: Fp2::zero(p) }
    }

    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero() && self.c.is_zero()
    }

    pub fn add(&self, other: &Self) -> Self {
        Self { a: self.a.add(&other.a), b: self.b.add(&other.b), c: self.c.add(&other.c) }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self { a: self.a.sub(&other.a), b: self.b.sub(&other.b), c: self.c.sub(&other.c) }
    }

    pub fn neg(&self) -> Self {
        Self { a: self.a.neg(), b: self.b.neg(), c: self.c.neg() }
    }

    // Fp6 涔樻硶锛歷鲁 = i
    pub fn mul(&self, other: &Self) -> Self {
        let aa = self.a.mul(&other.a);
        let bb = self.b.mul(&other.b);
        let cc = self.c.mul(&other.c);

        // (a+bv+cv虏)(a'+b'v+c'v虏)
        // = aa' + (ab'+a'b)v + (ac'+a'c+bb')v虏 + (bc'+b'c)v鲁 + cc'v鈦?        // 鐢变簬 v鲁 = i锛寁鈦?= iv锛?        // 甯告暟椤? aa' + (bc'+b'c)路i
        // v 椤? (ab'+a'b) + cc'路i
        // v虏 椤? (ac'+a'c+bb')

        let t0 = self.a.mul(&other.b).add(&self.b.mul(&other.a));
        let t1 = self.a.mul(&other.c).add(&self.c.mul(&other.a)).add(&bb);
        let t2 = self.b.mul(&other.c).add(&self.c.mul(&other.b));

        // 涔樹互 i锛欶p2(a,b) * i = Fp2(-b, a)
        let t2_i = Fp2::new(t2.b.neg(), t2.a);
        let cc_i = Fp2::new(cc.b.neg(), cc.a);

        Self {
            a: aa.add(&t2_i),
            b: t0.add(&cc_i),
            c: t1,
        }
    }

    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let s1 = self.a.mul(&self.b).add(&self.a.mul(&self.b));
        let s2 = self.a.sub(&self.b).add(&self.c);
        let s2 = s2.sqr();
        let bc = self.b.mul(&self.c);
        let s3 = bc.add(&bc);
        let s4 = self.c.sqr();

        let s3_i = Fp2::new(s3.b.neg(), s3.a);
        let s4_i = Fp2::new(s4.b.neg(), s4.a);

        Self {
            a: s0.add(&s3_i),
            b: s1.add(&s4_i),
            c: s1.add(&s2).add(&s3).sub(&s0).sub(&s4),
        }
    }

    pub fn inv(&self) -> Self {
        // 浣跨敤閫愬眰姹傞€?        let p = self.a.a.p;
        let _zero = Fp2::zero(p);
        let _one = Fp2::one(p);

        // 璁＄畻 1/(a+bv+cv虏) 浣跨敤鎵╁睍娆у嚑閲屽緱
        let t0 = self.a.sqr().sub(&self.b.mul(&self.c).mul_by_i());
        let t1 = self.c.sqr().mul_by_i().sub(&self.a.mul(&self.b));
        let t2 = self.b.sqr().sub(&self.a.mul(&self.c));

        let t = self.a.mul(&t0).add(&self.c.mul(&t1)).add(&self.b.mul(&t2));
        // 瀹屾暣 Fp2 姹傞€?        let t_actual_inv = t.inv();

        Self {
            a: t0.mul(&t_actual_inv),
            b: t1.mul(&t_actual_inv),
            c: t2.mul(&t_actual_inv),
        }
    }
}

impl Fp2 {
    /// 涔樹互 i锛堝嵆 Fp2(0,1)锛夛細(a + bi) * i = -b + ai
    pub fn mul_by_i(&self) -> Self {
        Self { a: self.b.neg(), b: self.a }
    }
}

impl Fp12 {
    pub fn zero(p: U256) -> Self {
        Self { a: Fp6::zero(p), b: Fp6::zero(p) }
    }

    pub fn one(p: U256) -> Self {
        Self { a: Fp6::one(p), b: Fp6::zero(p) }
    }

    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero()
    }

    pub fn add(&self, other: &Self) -> Self {
        Self { a: self.a.add(&other.a), b: self.b.add(&other.b) }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self { a: self.a.sub(&other.a), b: self.b.sub(&other.b) }
    }

    // (a + bw)(c + dw) = (ac + bd路w虏) + (ad + bc)w
    // w虏 = v锛團p6 涓殑 v锛?    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let t = self.a.add(&self.b);
        let t2 = other.a.add(&other.b);
        let ad_bc = t.mul(&t2).sub(&ac).sub(&bd);

        // bd * w虏 = bd * v 鈫?Fp6(a,b,c) * v = Fp6(c路i, a, b)
        let bd_v = Fp6 {
            a: Fp2::new(bd.c.b.neg(), bd.c.a),
            b: bd.a,
            c: bd.b,
        };

        Self {
            a: ac.add(&bd_v),
            b: ad_bc,
        }
    }

    pub fn inv(&self) -> Self {
        // (a + bw)^(-1) = (a - bw) / (a虏 - b虏路v)
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        let b2_v = Fp6 {
            a: Fp2::new(b2.c.b.neg(), b2.c.a),
            b: b2.a,
            c: b2.b,
        };
        let norm = a2.sub(&b2_v);
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }

    /// Fp12 骞虫柟 鈥?Chung-Hasan SQR3 绠楁硶
    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let s1 = self.a.mul(&self.b).add(&self.a.mul(&self.b)); // 2ab
        let s2 = self.b.sqr();
        // 涔樹互 v锛欶p6(a,b,c)*v = Fp6(c*i, a, b)
        let s2_v = Fp6 {
            a: Fp2::new(s2.c.b.neg(), s2.c.a),
            b: s2.a,
            c: s2.b,
        };
        Self {
            a: s0.add(&s2_v),
            b: s1,
        }
    }

    /// Frobenius 鑷悓鏋勶細x 鈫?x^p锛堢敤浜?Final Exponentiation锛?    pub fn frobenius(&self) -> Self {
        // 瀵逛簬 SM9 鏇茬嚎锛孎robenius 灏?Fp12 鍏冪礌鏄犲皠涓猴細
        // a.a 鈫?a.a, a.b 鈫?a.b路尾^((p-1)/2), a.c 鈫?a.c路尾^(p-1)
        // 鍏朵腑 尾 鏄?Fp2 涓殑闈炲钩鏂瑰厓
        // 绠€鍖栧疄鐜帮細鐢变簬鎴戜滑娌℃湁棰勮绠?Frobenius 绯绘暟锛?        // 浣跨敤 pow(p) 浠ｆ浛
        let p = self.a.a.a.p;
        self.pow(&p)
    }

    pub fn pow(&self, exp: &U256) -> Self {
        let p = self.a.a.a.p;
        let mut result = Self::one(p);
        let mut base = *self;
        for i in 0..256 {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            if (exp.words[word_idx] >> bit_idx) & 1 == 1 {
                result = result.mul(&base);
            }
            base = base.sqr();
        }
        result
    }

    /// U512 鎸囨暟骞傝繍绠楋細self^exp锛宔xp 涓?512-bit 澶ф暟
    pub fn pow_u512(&self, exp: &U512) -> Self {
        let p = self.a.a.a.p;
        let mut result = Self::one(p);
        let mut base = *self;
        for i in 0..512 {
            if exp.bit(i) {
                result = result.mul(&base);
            }
            base = base.sqr();
        }
        result
    }
}
