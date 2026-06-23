//! Montgomery 域 Fp12 试验类型。

use super::fp6::Fp6Mont;
use crate::crypto::big_int::U256;

/// Phase 3B 试验类型：Montgomery 域 Fp12，元素为 a + b·w，w² = v。
///
/// 踩坑记录：Fp12 的二次扩张不是 `w²=-1`，而是 `w²=v`。
/// 因此 `bd·w²` / `b²·w²` 需要在 Fp6 中执行 `·v`，槽位变换为
/// `(x,y,z)·v = (z·u, x, y)`。这条链路同时依赖 Fp2 的 `u²=-2` 和
/// Fp6 的 `v³=u`，是配对/Frobenius/final exponentiation 的核心风险点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12Mont {
    pub a: Fp6Mont,
    pub b: Fp6Mont,
    p: U256,
}

impl Fp12Mont {
    pub fn new(
        a: ((U256, U256), (U256, U256), (U256, U256)),
        b: ((U256, U256), (U256, U256), (U256, U256)),
        p: U256,
    ) -> Self {
        Self {
            a: Fp6Mont::new(a.0, a.1, a.2, p),
            b: Fp6Mont::new(b.0, b.1, b.2, p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(
            (
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            (
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            p,
        )
    }

    pub fn one(p: U256) -> Self {
        Self::new(
            (
                (U256::ONE, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            (
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
                (U256::ZERO, U256::ZERO),
            ),
            p,
        )
    }

    pub fn to_u256_pair(
        &self,
    ) -> (
        ((U256, U256), (U256, U256), (U256, U256)),
        ((U256, U256), (U256, U256), (U256, U256)),
    ) {
        (self.a.to_u256_triple(), self.b.to_u256_triple())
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
        let t = self.a.add(&self.b);
        let t2 = other.a.add(&other.b);
        let ad_bc = t.mul(&t2).sub(&ac).sub(&bd);
        Self {
            a: ac.add(&bd.mul_by_v()),
            b: ad_bc,
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let s1 = self.a.mul(&self.b).add(&self.a.mul(&self.b));
        let s2 = self.b.sqr();
        Self {
            a: s0.add(&s2.mul_by_v()),
            b: s1,
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        let norm = a2.sub(&b2.mul_by_v());
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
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
}
