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

    pub(crate) fn select(a: &Self, b: &Self, mask: u64) -> Self {
        Self {
            a: FpMont::select(&a.a, &b.a, mask),
            b: FpMont::select(&a.b, &b.b, mask),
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

    /// Karatsuba 乘法（3 次 FpMont::mul），u² = -2
    ///
    /// 性能要点：2bd 用 `bd.add(&bd)` 替代 `bd.mul(&FpMont::new(2,p))`。
    /// Montgomery 域中加法天然正确（(xR)+(xR)=(2x)R），避免每次 mul
    /// 触发 `to_montgomery → montgomery_r2_mod_p → r.mul_mod` 的昂贵路径。
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        // Karatsuba 中项：(a+b)(c+d) - ac - bd = ad + bc
        let ad_bc = self
            .a
            .add(&self.b)
            .mul(&other.a.add(&other.b))
            .sub(&ac)
            .sub(&bd);
        // 2bd 用加法替代乘法
        let two_bd = bd.add(&bd);
        Self {
            a: ac.sub(&two_bd), // ac - 2bd（u² = -2）
            b: ad_bc,
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let ab = self.a.mul(&self.b);
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        // 2b² 用加法替代乘法，避免 to_montgomery
        let two_b2 = b2.add(&b2);
        Self {
            a: a2.sub(&two_b2), // a² - 2b²（u² = -2）
            b: ab.add(&ab),     // 2ab
            p: self.p,
        }
    }

    pub fn mul_by_i(&self) -> Self {
        // -2b 用加法替代乘法，避免 to_montgomery
        let neg_b = self.b.neg();
        Self {
            a: neg_b.add(&neg_b), // -2b（u² = -2）
            b: self.a,            // a·u
            p: self.p,
        }
    }

    /// 乘以 FpMont 标量：用于 Miller line 求值中的 `line.a * yP` / `line.c * xP`。
    ///
    /// 为什么需要这个小函数：line 表已经缓存成 `LineEvalMont`，G1 的 `px/py` 也只需
    /// 在每次 Miller loop 开始时转一次 `FpMont`。之后每轮求值都可以直接做
    /// Montgomery 域内乘法。如果没有它，就会退回普通域求值再转回 Montgomery，
    /// v3.5 实测这会抵消 accumulator Montgomery 化的收益。
    pub fn mul_fp(&self, c: &FpMont) -> Self {
        Self {
            a: self.a.mul(c),
            b: self.b.mul(c),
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
        // 2b² 用加法替代乘法，避免 to_montgomery
        let b2 = self.b.sqr();
        let two_b2 = b2.add(&b2);
        let norm = self.a.sqr().add(&two_b2); // a² + 2b²
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
            p: self.p,
        }
    }

    /// U256 指数幂运算（朴素 square-and-multiply）
    ///
    /// 仅在预计算 Frobenius 常数时调用一次，不进入热路径。
    pub fn pow_u256(&self, exp: &U256) -> Self {
        let mut result = Self::one(self.p);
        let mut base = *self;
        for i in 0..256 {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            // i < 256 → word_idx ≤ 3 恒在界内；get 兜底 0 消除裸索引
            if ((exp.words.get(word_idx).copied().unwrap_or(0)) >> bit_idx) & 1 == 1 {
                result = result.mul(&base);
            }
            base = base.sqr();
        }
        result
    }
}
