//! Montgomery 域 Fp2 试验类型。

use super::fp::FpMont;
use crate::crypto::big_int::U256;

/// Phase 3B 试验类型：Montgomery 域 Fp2，元素为 a + b·u，u² = -2。
///
/// 踩坑记录：SM9 这里的二次扩域不是常见的 `i²=-1`，而是 `u²=-2`。
/// 之前 Fp6/Fp12 曾因扩域规约因子漏乘导致配对双线性失败，所以 Fp2Mont
/// 必须逐项对照现有 Fp2 的 `mul/sqr/mul_by_i/conj` 语义，不能只测加减法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp2Mont {
    a: FpMont,
    b: FpMont,
    p: U256,
}

impl Fp2Mont {
    pub fn new(a: U256, b: U256, p: U256) -> Self {
        Self {
            a: FpMont::new(a, p),
            b: FpMont::new(b, p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(U256::ZERO, U256::ZERO, p)
    }

    pub fn one(p: U256) -> Self {
        Self::new(U256::ONE, U256::ZERO, p)
    }

    pub fn to_u256_pair(&self) -> (U256, U256) {
        (self.a.to_u256(), self.b.to_u256())
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
            p: self.p,
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        Self {
            a: ac.sub(&bd.mul(&two)),
            b: ad.add(&bc),
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let ab = self.a.mul(&self.b);
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        Self {
            a: a2.sub(&b2.mul(&two)),
            b: ab.add(&ab),
            p: self.p,
        }
    }

    pub fn mul_by_i(&self) -> Self {
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        Self {
            a: self.b.neg().mul(&two),
            b: self.a,
            p: self.p,
        }
    }

    pub fn conj(&self) -> Self {
        Self {
            a: self.a,
            b: self.b.neg(),
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        let two = FpMont::new(U256::new(2, 0, 0, 0), self.p);
        let norm = self.a.sqr().add(&self.b.sqr().mul(&two));
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
            p: self.p,
        }
    }
}
