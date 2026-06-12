/// 有限域运算 — 用于 SM2/SM9
///
/// - Fp：素数域（SM2/SM9 共用）
/// - Fp2：二次扩域（SM9 配对需要）
/// - Fp4：四次扩域（SM9 配对需要）
/// - Fp12：十二次扩域（SM9 Tate 配对的目标域）
///
/// 所有运算复用 big_int::U256 的模运算

use super::big_int::{U256, U512};

// ═══════════════════════════════════════════════════════════════
// Fp — 素数域 GF(p)
// ═══════════════════════════════════════════════════════════════

/// 素数域元素（SM2/SM9 共用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

// ═══════════════════════════════════════════════════════════════
// Fp2 — 二次扩域 GF(p^2)，元素形式 a + b·i，i² = -1
// ═══════════════════════════════════════════════════════════════

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp2 {
    pub a: Fp, // 实部
    pub b: Fp, // 虚部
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
    // 因为 i² = -1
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

    // (a + bi)² = (a² - b²) + 2abi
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

    // (a + bi)^(-1) = (a - bi) / (a² + b²)
    pub fn inv(&self) -> Self {
        let norm_inv = self.a.sqr().add(&self.b.sqr()).inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// Fp4 — 四次扩域 GF(p^4)，元素形式 a + b·v，v² = i（即 v² = -1 的平方根）
// ═══════════════════════════════════════════════════════════════

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp4 {
    pub a: Fp2, // 实部
    pub b: Fp2, // 虚部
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

    // (a + bv)(c + dv) = (ac + bd·v²) + (ad + bc)v
    // v² = i (Fp2 中的 i)
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        // bd * v² = bd * i → (bd.b, bd.a) 的形式（乘以 i = (0,1)）
        let bd_times_i = Fp2::new(bd.b.neg(), bd.a);
        Self {
            a: ac.add(&bd_times_i),
            b: ad.add(&bc),
        }
    }

    pub fn neg(&self) -> Self {
        Self { a: self.a.neg(), b: self.b.neg() }
    }

    pub fn inv(&self) -> Self {
        // (a + bv)^(-1) = (a - bv) / (a² - b²·v²)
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

// ═══════════════════════════════════════════════════════════════
// Fp12 — 十二次扩域 GF(p^12)，Tate 配对的目标域
// 元素形式 a + b·w，w² = v（即 w⁶ = i）
// ═══════════════════════════════════════════════════════════════

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12 {
    pub a: Fp6, // 实部
    pub b: Fp6, // 虚部
}

/// Fp6 = Fp2[v]/(v³ - i)，元素形式 a + b·v + c·v²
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

    // Fp6 乘法：v³ = i
    pub fn mul(&self, other: &Self) -> Self {
        let aa = self.a.mul(&other.a);
        let bb = self.b.mul(&other.b);
        let cc = self.c.mul(&other.c);

        // (a+bv+cv²)(a'+b'v+c'v²)
        // = aa' + (ab'+a'b)v + (ac'+a'c+bb')v² + (bc'+b'c)v³ + cc'v⁴
        // 由于 v³ = i，v⁴ = iv：
        // 常数项: aa' + (bc'+b'c)·i
        // v 项: (ab'+a'b) + cc'·i
        // v² 项: (ac'+a'c+bb')

        let t0 = self.a.mul(&other.b).add(&self.b.mul(&other.a));
        let t1 = self.a.mul(&other.c).add(&self.c.mul(&other.a)).add(&bb);
        let t2 = self.b.mul(&other.c).add(&self.c.mul(&other.b));

        // 乘以 i：Fp2(a,b) * i = Fp2(-b, a)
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
        // 使用逐层求逆
        let p = self.a.a.p;
        let _zero = Fp2::zero(p);
        let _one = Fp2::one(p);

        // 计算 1/(a+bv+cv²) 使用扩展欧几里得
        let t0 = self.a.sqr().sub(&self.b.mul(&self.c).mul_by_i());
        let t1 = self.c.sqr().mul_by_i().sub(&self.a.mul(&self.b));
        let t2 = self.b.sqr().sub(&self.a.mul(&self.c));

        let t = self.a.mul(&t0).add(&self.c.mul(&t1)).add(&self.b.mul(&t2));
        // 完整 Fp2 求逆
        let t_actual_inv = t.inv();

        Self {
            a: t0.mul(&t_actual_inv),
            b: t1.mul(&t_actual_inv),
            c: t2.mul(&t_actual_inv),
        }
    }
}

impl Fp2 {
    /// 乘以 i（即 Fp2(0,1)）：(a + bi) * i = -b + ai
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

    // (a + bw)(c + dw) = (ac + bd·w²) + (ad + bc)w
    // w² = v（Fp6 中的 v）
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let t = self.a.add(&self.b);
        let t2 = other.a.add(&other.b);
        let ad_bc = t.mul(&t2).sub(&ac).sub(&bd);

        // bd * w² = bd * v → Fp6(a,b,c) * v = Fp6(c·i, a, b)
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
        // (a + bw)^(-1) = (a - bw) / (a² - b²·v)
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

    /// Fp12 平方 — Chung-Hasan SQR3 算法
    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let s1 = self.a.mul(&self.b).add(&self.a.mul(&self.b)); // 2ab
        let s2 = self.b.sqr();
        // 乘以 v：Fp6(a,b,c)*v = Fp6(c*i, a, b)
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

    /// Frobenius 自同构：x → x^p（用于 Final Exponentiation）
    pub fn frobenius(&self) -> Self {
        // 对于 SM9 曲线，Frobenius 将 Fp12 元素映射为：
        // a.a → a.a, a.b → a.b·β^((p-1)/2), a.c → a.c·β^(p-1)
        // 其中 β 是 Fp2 中的非平方元
        // 简化实现：由于我们没有预计算 Frobenius 系数，
        // 使用 pow(p) 代替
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

    /// U512 指数幂运算：self^exp，exp 为 512-bit 大数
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
