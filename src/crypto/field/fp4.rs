//! 四次扩域 GF(p^4) 实现
//!
//! 元素形式 a + b·v，v² = u（u 是 Fp2 生成元，u² = -2）
//! SM9 配对运算的 cyclotomic 优化可能需要此类型。
//!
//! 实现成熟度: [Partial]（域算术已实现，独立 KAT 较少，正确性依赖 SM9 配对链路验证）

use super::super::big_int::U256;
use super::fp::Fp2;

/// 四次扩域元素 a + b·v
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp4 {
    pub a: Fp2, // 实部
    pub b: Fp2, // 虚部
}

impl Fp4 {
    /// 零元
    pub fn zero(p: U256) -> Self {
        Self {
            a: Fp2::zero(p),
            b: Fp2::zero(p),
        }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self {
            a: Fp2::one(p),
            b: Fp2::zero(p),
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

    /// 乘法：(a + bv)(c + dv) = (ac + bd·v²) + (ad + bc)v，v² = u
    ///
    /// bd·v² = bd·u，通过 Fp2::mul_by_i() 计算（u² = -2）
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        // S4 修复：bd * v² = bd * u，必须用 mul_by_i()（返回 -2b + au），
        // 而非手工 Fp2::new(-b, a)（缺少因子 2）
        let bd_times_u = bd.mul_by_i();
        Self {
            a: ac.add(&bd_times_u),
            b: ad.add(&bc),
        }
    }

    /// 取负
    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
        }
    }

    /// 乘法逆元：(a + bv)^(-1) = (a - bv) / (a² - b²·v²)
    ///
    /// v² = u，b²·v² = b²·u 通过 Fp2::mul_by_i() 计算
    pub fn inv(&self) -> Self {
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        // S4 修复：b² * v² = b² * u，必须用 mul_by_i()
        let b2_times_u = b2.mul_by_i();
        let norm = a2.sub(&b2_times_u);
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }
}
