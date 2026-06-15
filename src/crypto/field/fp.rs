//! 素数域 GF(p) 和二次扩域 GF(p^2) 实现
//!
//! - Fp：素数域元素（SM2/SM9 共用）
//! - Fp2：二次扩域元素 a + b·i，i² = -1（SM9 配对需要）

use super::super::big_int::U256;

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
    /// 构造素数域元素
    pub fn new(v: U256, p: U256) -> Self {
        Self { v, p }
    }

    /// 零元
    pub fn zero(p: U256) -> Self {
        Self { v: U256::ZERO, p }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self { v: U256::ONE, p }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.v.is_zero()
    }

    /// 加法
    pub fn add(&self, other: &Self) -> Self {
        Self {
            v: self.v.add_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    /// 减法
    pub fn sub(&self, other: &Self) -> Self {
        Self {
            v: self.v.sub_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    /// 乘法
    pub fn mul(&self, other: &Self) -> Self {
        Self {
            v: self.v.mul_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    /// 平方
    pub fn sqr(&self) -> Self {
        Self {
            v: self.v.sqr_mod(&self.p),
            p: self.p,
        }
    }

    /// 乘法逆元
    pub fn inv(&self) -> Self {
        Self {
            v: self.v.inv_mod(&self.p),
            p: self.p,
        }
    }

    /// 加法逆元（取负）
    pub fn neg(&self) -> Self {
        if self.is_zero() {
            *self
        } else {
            Self {
                v: self.p.sub_mod256(&self.v),
                p: self.p,
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// Fp2 — 二次扩域 GF(p^2)，元素形式 a + b·i，i² = -1
// ═══════════════════════════════════════════════════════════════

/// 二次扩域元素 a + b·i
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp2 {
    pub a: Fp, // 实部
    pub b: Fp, // 虚部
}

impl Fp2 {
    /// 构造二次扩域元素
    pub fn new(a: Fp, b: Fp) -> Self {
        Self { a, b }
    }

    /// 零元
    pub fn zero(p: U256) -> Self {
        Self {
            a: Fp::zero(p),
            b: Fp::zero(p),
        }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self {
            a: Fp::one(p),
            b: Fp::zero(p),
        }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero()
    }

    /// 加法：(a + bi) + (c + di) = (a+c) + (b+d)i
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

    /// 乘法：(a + bi)(c + di) = (ac - bd) + (ad + bc)i，因为 i² = -1
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        Self {
            a: ac.sub(&bd), // ac - bd
            b: ad.add(&bc), // ad + bc
        }
    }

    /// 平方：(a + bi)² = (a² - b²) + 2abi
    pub fn sqr(&self) -> Self {
        let ab = self.a.mul(&self.b);
        let a2_b2 = self.a.sqr().sub(&self.b.sqr());
        Self {
            a: a2_b2,
            b: ab.add(&ab), // 2ab
        }
    }

    /// 取负
    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
        }
    }

    /// 乘法逆元：(a + bi)^(-1) = (a - bi) / (a² + b²)
    pub fn inv(&self) -> Self {
        let norm_inv = self.a.sqr().add(&self.b.sqr()).inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }

    /// 乘以 i（即 Fp2(0,1)）：(a + bi) * i = -b + ai
    pub fn mul_by_i(&self) -> Self {
        Self {
            a: self.b.neg(),
            b: self.a,
        }
    }
}
