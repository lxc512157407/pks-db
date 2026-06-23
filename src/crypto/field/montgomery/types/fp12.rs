//! Montgomery 域 Fp12 试验类型。

use super::fp2::Fp2Mont;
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
    /// 返回域素数 p（出口转换需要）
    pub fn p(&self) -> U256 {
        self.p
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

    /// U256 指数幂运算：self^exp（Montgomery 域内 mul/sqr，无 roundtrip）
    pub fn pow(&self, exp: &U256) -> Self {
        let mut result = Self::one(self.p);
        let mut base = *self;
        // 从低位到高位扫描 256 bit，平方乘法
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

    /// u128 指数幂运算：self^exp，用于最终幂指数的 SM9 特定分解常量
    pub fn pow_u128(&self, exp: u128) -> Self {
        let mut result = Self::one(self.p);
        let mut base = *self;
        let mut n = exp;
        while n > 0 {
            if n & 1 == 1 {
                result = result.mul(&base);
            }
            base = base.sqr();
            n >>= 1;
        }
        result
    }

    /// Frobenius 自同构：x → x^p（朴素版本，256 次循环，仅用于正确性对照）
    pub fn frobenius(&self) -> Self {
        self.pow(&self.p)
    }

    /// 1 次 Frobenius x → x^p（朴素版本）
    #[inline]
    pub fn frobenius_p(&self) -> Self {
        self.frobenius()
    }

    /// 2 次 Frobenius x → x²（朴素版本）
    #[inline]
    pub fn frobenius_p2(&self) -> Self {
        self.frobenius().frobenius()
    }

    /// 3 次 Frobenius x → x³（朴素版本）
    #[inline]
    pub fn frobenius_p3(&self) -> Self {
        let p1 = self.frobenius();
        let p2 = p1.frobenius();
        p2.frobenius()
    }

    // ── Frobenius 线性变换（预计算常数，O(1) 替代 pow(p) 的 256 循环）──
    //
    // Reason: pow(p) 每次 256 次 square-and-multiply，每次 Fp12::sqr/mul
    // 折算 ~100 次 Fp mul。一次 final_exp 调用 ~10 次 frobenius，
    // 总计 ~256000 次 Fp mul 纯用于 Frobenius。
    // 线性变换版本：每次仅 6 次共轭 + 4 次 Fp2 mul + 1 次 Fp6 mul ≈ 30 次 Fp mul。
    // 加上入口预计算 γ₁/γ₂/δ（各一次 pow_u256），总计从 ~256000 降到 ~300+768。

    /// Fp6 Frobenius 线性变换辅助函数
    ///
    /// (a₀, a₁, a₂) → (σ(a₀), σ(a₁)·γ₁, σ(a₂)·γ₂)
    /// 其中 σ 是 Fp2 共轭（u^p = -u），γ₁ = u^{(p-1)/3}，γ₂ = γ₁²
    #[inline]
    fn fp6_frob(a: &Fp6Mont, gamma1: &Fp2Mont, gamma2: &Fp2Mont) -> Fp6Mont {
        Fp6Mont {
            a: a.a.conj(),
            b: a.b.conj().mul(gamma1),
            c: a.c.conj().mul(gamma2),
            p: a.p,
        }
    }

    /// 快速 Frobenius x → x^p（线性变换版本）
    ///
    /// f = (A, B) ∈ Fp12 = Fp6 + w·Fp6
    /// f^p = (A^p, B^p · δ)
    /// 其中 δ = w^{p-1} = v^{(p-1)/2}（w²=v 下 w^{p-1}=(w²)^{(p-1)/2}=v^{(p-1)/2}）
    ///
    /// 性能：从 pow(p) 的 256 次循环（~40000 次 Fp mul）降为
    /// 6 次共轭 + 4 次 Fp2 mul + 1 次 Fp6 mul（~30 次 Fp mul）。
    pub fn frobenius_p_fast(&self, gamma1: &Fp2Mont, gamma2: &Fp2Mont, delta: &Fp6Mont) -> Self {
        let a_frob = Self::fp6_frob(&self.a, gamma1, gamma2);
        let b_frob = Self::fp6_frob(&self.b, gamma1, gamma2);
        let b_frob_delta = b_frob.mul(delta);
        Self {
            a: a_frob,
            b: b_frob_delta,
            p: self.p,
        }
    }

    /// 快速 2 次 Frobenius x → x^{p²}
    #[inline]
    pub fn frobenius_p2_fast(&self, gamma1: &Fp2Mont, gamma2: &Fp2Mont, delta: &Fp6Mont) -> Self {
        self.frobenius_p_fast(gamma1, gamma2, delta)
            .frobenius_p_fast(gamma1, gamma2, delta)
    }

    /// 快速 3 次 Frobenius x → x^{p³}
    #[inline]
    pub fn frobenius_p3_fast(&self, gamma1: &Fp2Mont, gamma2: &Fp2Mont, delta: &Fp6Mont) -> Self {
        self.frobenius_p_fast(gamma1, gamma2, delta)
            .frobenius_p_fast(gamma1, gamma2, delta)
            .frobenius_p_fast(gamma1, gamma2, delta)
    }

    /// 乘以稀疏线函数（R-ate Miller loop 核心运算）
    ///
    /// LineEvalMont 仅占 a.a、b.b、b.c 三个 Fp2 槽位，按稀疏形状展开，
    /// 避免构造完整 Fp12 后触发三次全量 Fp6 乘法。
    pub fn mul_by_line(&self, l: &LineEvalMont) -> Self {
        let ac = self.a.mul_by_fp2(&l.a);
        let bd = self.b.mul_by_sparse_v_v2(&l.b, &l.c);
        let ad = self.a.mul_by_sparse_v_v2(&l.b, &l.c);
        let bc = self.b.mul_by_fp2(&l.a);

        // w²=v：实部需把 bd 额外乘 v，Fp6(x,y,z)·v = (z·u, x, y)
        let bd_v = Fp6Mont {
            a: bd.c.mul_by_i(),
            b: bd.a,
            c: bd.b,
            p: self.p,
        };

        Self {
            a: ac.add(&bd_v),
            b: ad.add(&bc),
            p: self.p,
        }
    }
}

/// Montgomery 域线函数稀疏表示（R-ate 配对专用）
///
/// 槽位约定与普通域 LineEval 一致：
///   - `a`: yP 系数 → Fp12.a.a（1 槽）
///   - `b`: 常数项 → Fp12.b.b（v·w 槽）
///   - `c`: xP 系数 → Fp12.b.c（v²·w 槽）
#[derive(Clone, Copy, Debug)]
pub struct LineEvalMont {
    pub a: Fp2Mont,
    pub b: Fp2Mont,
    pub c: Fp2Mont,
}
