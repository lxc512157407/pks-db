//! 基础算术（自 fp12.rs 1:1 下沉）：构造/零一/add/sub/neg/mul/sqr/inv/conj/pow。

//! Montgomery 域 Fp12 试验类型。

use super::super::fp2::Fp2Mont;
use super::super::fp6::Fp6Mont;
use crate::crypto::big_int::U256;
use super::Fp12Mont;

impl Fp12Mont {
    /// 返回域素数 p（出口转换需要）
    pub fn p(&self) -> U256 {
        self.p
    }

    /// 从两个 Fp6Mont 分量构造 Fp12Mont = a + b·w
    pub fn from_fp6(a: Fp6Mont, b: Fp6Mont, p: U256) -> Self {
        Self { a, b, p }
    }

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

    // 返回类型精确反映 Fp12 = Fp6² = (Fp2³)² 的分层代数结构，嵌套不可简化
    #[allow(clippy::type_complexity)]
    pub fn to_u256_pair(
        &self,
    ) -> (
        ((U256, U256), (U256, U256), (U256, U256)),
        ((U256, U256), (U256, U256), (U256, U256)),
    ) {
        (self.a.to_u256_triple(), self.b.to_u256_triple())
    }

    pub(crate) fn select(a: &Self, b: &Self, mask: u64) -> Self {
        Self {
            a: Fp6Mont::select(&a.a, &b.a, mask),
            b: Fp6Mont::select(&a.b, &b.b, mask),
            p: a.p,
        }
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
        let ab = self.a.mul(&self.b);
        let s1 = ab.add(&ab);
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
}
