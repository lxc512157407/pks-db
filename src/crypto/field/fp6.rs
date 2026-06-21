//! 六次扩域 GF(p^6) 实现
//!
//! Fp6 = Fp2[v]/(v³ - u)，元素形式 a + b·v + c·v²
//! SM9 配对运算中 Fp12 的组成部分。
//!
//! 注意：u 是 Fp2 的不可约元素（u² = -2），v³ = u 用于 Fp6 扩张。
//!
//! 实现成熟度: [Partial]（域算术已实现，独立 KAT 较少，正确性依赖 SM9 配对链路验证）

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

    /// Fp6 乘法：v³ = u（Fp2 的不可约元素，u² = -2）
    pub fn mul(&self, other: &Self) -> Self {
        let aa = self.a.mul(&other.a);
        let bb = self.b.mul(&other.b);
        let cc = self.c.mul(&other.c);

        let t0 = self.a.mul(&other.b).add(&self.b.mul(&other.a));
        let t1 = self.a.mul(&other.c).add(&self.c.mul(&other.a)).add(&bb);
        let t2 = self.b.mul(&other.c).add(&self.c.mul(&other.b));

        // 乘以 u：调用 Fp2::mul_by_i（语义为 u-乘法，u² = -2）
        Self {
            a: aa.add(&t2.mul_by_i()),
            b: t0.add(&cc.mul_by_i()),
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

        Self {
            a: s0.add(&s3.mul_by_i()),
            b: s1.add(&s4.mul_by_i()),
            c: s1.add(&s2).add(&s3).sub(&s0).sub(&s4),
        }
    }

    /// 乘法逆元
    ///
    /// 数学推导：1/x = conj(x) / N(x)，其中
    ///   - conj(x) = t0 + t1·v + t2·v²（代数共轭，满足 x·conj(x) = N(x)）
    ///   - N(x) = a·t0 + (b·t2 + c·t1)·u ∈ Fp2（Fp6 → Fp2 范数）
    ///
    /// Reason: 关键修正——t 的第二项必须乘以 u（因 v³=u 规约）。
    ///   x · conj(x) 展开后 v³ 项贡献 (b·t2 + c·t1)·u，不是平凡的 b·t2 + c·t1。
    ///   原实现漏了 mul_by_i()，导致 t ≠ N(x)，inv 结果错误。
    pub fn inv(&self) -> Self {
        let t0 = self.a.sqr().sub(&self.b.mul(&self.c).mul_by_i());    // a² - bc·u
        let t1 = self.c.sqr().mul_by_i().sub(&self.a.mul(&self.b));    // c²·u - ab
        let t2 = self.b.sqr().sub(&self.a.mul(&self.c));                // b² - ac

        // N(x) = a·t0 + (b·t2 + c·t1)·u（v³规约后的范数，必须是 Fp2 元素）
        let bt2_plus_ct1 = self.b.mul(&t2).add(&self.c.mul(&t1));
        let t = self.a.mul(&t0).add(&bt2_plus_ct1.mul_by_i());
        let t_actual_inv = t.inv();

        Self {
            a: t0.mul(&t_actual_inv),
            b: t1.mul(&t_actual_inv),
            c: t2.mul(&t_actual_inv),
        }
    }
}
