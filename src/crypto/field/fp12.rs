//! 十二次扩域 GF(p^12) 实现
//!
//! 元素形式 a + b·w，w² = v（即 w⁶ = i）
//! SM9 Tate 配对的目标域。
//!
//! 实现成熟度: [Partial]（域算术已实现，独立 KAT 较少，正确性依赖 SM9 配对链路验证）

use super::super::big_int::U256;
use super::fp::Fp2;
use super::fp6::Fp6;

/// 十二次扩域元素 a + b·w
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12 {
    pub a: Fp6, // 实部
    pub b: Fp6, // 虚部
}

impl Fp12 {
    /// 零元
    pub fn zero(p: U256) -> Self {
        Self {
            a: Fp6::zero(p),
            b: Fp6::zero(p),
        }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self {
            a: Fp6::one(p),
            b: Fp6::zero(p),
        }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero()
    }

    /// 加法
    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
        }
    }

    /// 减法
    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
        }
    }

    /// 乘法：(a + bw)(c + dw) = (ac + bd·w²) + (ad + bc)w，w² = v
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let t = self.a.add(&self.b);
        let t2 = other.a.add(&other.b);
        let ad_bc = t.mul(&t2).sub(&ac).sub(&bd);

        // bd * w² = bd * v → Fp6(a,b,c) * v = Fp6(c·i, a, b)
        // B55 验证：Fp6 = Fp2[v]/(v³-i)，乘以 v 得 av+bv²+cv³ = av+bv²+c·i，
        // 即 Fp6(c·i, a, b)。Fp2 * i = Fp2(-b, a)，故 c·i = Fp2::new(c.b.neg(), c.a)。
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

    /// 乘法逆元：(a + bw)^(-1) = (a - bw) / (a² - b²·v)
    pub fn inv(&self) -> Self {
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
        let p = self.a.a.a.p;
        self.pow(&p)
    }

    /// U256 指数幂运算：self^exp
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
    pub fn pow_u512(&self, exp: &super::super::big_int::U512) -> Self {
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
