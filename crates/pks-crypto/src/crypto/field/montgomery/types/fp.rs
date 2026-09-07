//! Montgomery 域 Fp 试验类型。

use crate::crypto::big_int::U256;
use crate::crypto::field::montgomery::{
    from_montgomery, montgomery_mul_cios, montgomery_sqr_cios, to_montgomery,
};

/// Phase 3B 试验类型：Montgomery 域 Fp。
///
/// `v` 始终保存 `xR mod p`。该类型暂不接入主 `Fp` 路径，
/// 只用于验证 Montgomery 表示在 Fp 层的完整语义。
///
/// 主要思路：先把域表示边界显式化，所有出入口都通过 `new()` / `to_u256()`。
/// 这样后续迁移 Fp2/Fp6/Fp12 时，测试能立刻发现“普通域和 Montgomery 域混用”的问题。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FpMont {
    v: U256,
    p: U256,
}

impl FpMont {
    pub fn new(x: U256, p: U256) -> Self {
        Self {
            v: to_montgomery(&x, &p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(U256::ZERO, p)
    }

    pub fn one(p: U256) -> Self {
        Self::new(U256::ONE, p)
    }

    pub fn from_montgomery_raw(v: U256, p: U256) -> Self {
        Self { v, p }
    }

    pub fn to_u256(&self) -> U256 {
        from_montgomery(&self.v, &self.p)
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            v: self.v.add_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            v: self.v.sub_mod(&other.v, &self.p),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            v: U256::ZERO.sub_mod(&self.v, &self.p),
            p: self.p,
        }
    }

    pub fn mul(&self, other: &Self) -> Self {
        Self {
            v: montgomery_mul_cios(&self.v, &other.v, &self.p),
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        Self {
            v: montgomery_sqr_cios(&self.v, &self.p),
            p: self.p,
        }
    }

    pub(crate) fn select(a: &Self, b: &Self, mask: u64) -> Self {
        // from_fn 闭包参数 i ∈ 0..4 与 words 长度恒等；get 兜底 0 消除裸索引
        let words = std::array::from_fn(|i| {
            (a.v.words.get(i).copied().unwrap_or(0) & mask)
                | (b.v.words.get(i).copied().unwrap_or(0) & !mask)
        });
        Self {
            v: U256 { words },
            p: a.p,
        }
    }

    pub fn inv(&self) -> Self {
        Self::new(self.to_u256().inv_mod(&self.p), self.p)
    }
}
