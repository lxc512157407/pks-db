//! 六次扩域 GF(p^6) 实现
//!
//! Fp6 = Fp2[v]/(v³ - i)，元素形式 a + b·v + c·v²
//! SM9 配对运算中 Fp12 的组成部分。

use super::super::big_int::U256;
use super::fp::Fp2;

/// 六次扩域元素 a + b·v + c·v²
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp6 {
    pub a: Fp2,
    pub b: Fp2,
    pub c: Fp2,
}

impl Fp6 {
    /// 零元
    pub fn zero(p: U256) -> Self {
        Self {
            a: Fp2::zero(p),
            b: Fp2::zero(p),
            c: Fp2::zero(p),
        }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self {
            a: Fp2::one(p),
            b: Fp2::zero(p),
            c: Fp2::zero(p),
        }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero() && self.c.is_zero()
    }

    /// 加法
    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
            c: self.c.add(&other.c),
        }
    }

    /// 减法
    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
            c: self.c.sub(&other.c),
        }
    }

    /// 取负
    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
            c: self.c.neg(),
        }
    }

    /// Fp6 乘法：v³ = i
    pub fn mul(&self, other: &Self) -> Self {
        let aa = self.a.mul(&other.a);
        let bb = self.b.mul(&other.b);
        let cc = self.c.mul(&other.c);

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

    /// 平方运算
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

    /// 乘法逆元
    pub fn inv(&self) -> Self {
        let p = self.a.a.p;
        let _zero = Fp2::zero(p);
        let _one = Fp2::one(p);

        // 使用扩展欧几里得算法求逆
        let t0 = self.a.sqr().sub(&self.b.mul(&self.c).mul_by_i());
        let t1 = self.c.sqr().mul_by_i().sub(&self.a.mul(&self.b));
        let t2 = self.b.sqr().sub(&self.a.mul(&self.c));

        let t = self.a.mul(&t0).add(&self.c.mul(&t1)).add(&self.b.mul(&t2));
        let t_actual_inv = t.inv();

        Self {
            a: t0.mul(&t_actual_inv),
            b: t1.mul(&t_actual_inv),
            c: t2.mul(&t_actual_inv),
        }
    }
}
