//! Montgomery 域 Fp6 试验类型。

use super::fp2::Fp2Mont;
use crate::crypto::big_int::U256;

/// Phase 3B 试验类型：Montgomery 域 Fp6，元素为 a + b·v + c·v²，v³ = u。
///
/// 踩坑记录：Fp6 的规约不是 `v³=1`，而是 `v³=u`，其中 u 是 Fp2 的虚部基元。
/// 之前 Fp6::inv 漏掉范数里的 `·u` 规约，直接导致 Fp12::inv 和配对双线性失败。
/// 所以这里即使只是试验类型，也必须实现并测试 `inv()`，不能只验证乘法/平方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp6Mont {
    pub a: Fp2Mont,
    pub b: Fp2Mont,
    pub c: Fp2Mont,
    pub p: U256,
}

impl Fp6Mont {
    pub fn new(a: (U256, U256), b: (U256, U256), c: (U256, U256), p: U256) -> Self {
        Self {
            a: Fp2Mont::new(a.0, a.1, p),
            b: Fp2Mont::new(b.0, b.1, p),
            c: Fp2Mont::new(c.0, c.1, p),
            p,
        }
    }

    pub fn zero(p: U256) -> Self {
        Self::new(
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            p,
        )
    }

    pub fn one(p: U256) -> Self {
        Self::new(
            (U256::ONE, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            p,
        )
    }

    pub fn to_u256_triple(&self) -> ((U256, U256), (U256, U256), (U256, U256)) {
        (
            self.a.to_u256_pair(),
            self.b.to_u256_pair(),
            self.c.to_u256_pair(),
        )
    }

    pub(crate) fn select(a: &Self, b: &Self, mask: u64) -> Self {
        Self {
            a: Fp2Mont::select(&a.a, &b.a, mask),
            b: Fp2Mont::select(&a.b, &b.b, mask),
            c: Fp2Mont::select(&a.c, &b.c, mask),
            p: a.p,
        }
    }

    pub fn add(&self, other: &Self) -> Self {
        Self {
            a: self.a.add(&other.a),
            b: self.b.add(&other.b),
            c: self.c.add(&other.c),
            p: self.p,
        }
    }

    pub fn sub(&self, other: &Self) -> Self {
        Self {
            a: self.a.sub(&other.a),
            b: self.b.sub(&other.b),
            c: self.c.sub(&other.c),
            p: self.p,
        }
    }

    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
            c: self.c.neg(),
            p: self.p,
        }
    }

    /// Fp6Mont 乘法：Karatsuba，6 次 Fp2Mont::mul 替代 9 次 schoolbook。
    ///
    /// 与普通域 `Fp6::mul`（fp6.rs:72）公式完全一致，底层从 Fp2 换成 Fp2Mont。
    /// v³ = u（u² = -2）。组装：
    ///   c0 = m0 + (m4-m1-m2)·u
    ///   c1 = (m3-m0-m1) + m2·u
    ///   c2 = (m5-m0-m2) + m1
    ///
    /// 踩坑记录：之前这里是朴素 9-mul schoolbook（每个交叉项单独算），
    /// 在 Fp12 Miller Loop 热路径中大量调用，是配对的主要瓶颈。
    /// Karatsuba 把 Fp2Mont::mul 调用数从 9 降到 6，每次省 3 次 Fp 级
    /// Montgomery CIOS（~3×0.192μs ≈ 0.58μs），对密集 Fp6 乘法收益显著。
    pub fn mul(&self, other: &Self) -> Self {
        // 6 次 Fp2Mont::mul（schoolbook 需 9 次）
        let m0 = self.a.mul(&other.a); // a·a'
        let m1 = self.b.mul(&other.b); // b·b'
        let m2 = self.c.mul(&other.c); // c·c'
        let m3 = self.a.add(&self.b).mul(&other.a.add(&other.b)); // (a+b)(a'+b')
        let m4 = self.b.add(&self.c).mul(&other.b.add(&other.c)); // (b+c)(b'+c')
        let m5 = self.a.add(&self.c).mul(&other.a.add(&other.c)); // (a+c)(a'+c')

        // 中项推导（消除高阶交叉项）：
        //   a·b'+b·a' = m3 - m0 - m1
        //   b·c'+c·b' = m4 - m1 - m2
        //   a·c'+c·a' = m5 - m0 - m2
        let ab_ba = m3.sub(&m0).sub(&m1);
        let bc_cb = m4.sub(&m1).sub(&m2);
        let ac_ca = m5.sub(&m0).sub(&m2);

        // 组装（v³=u）：a 槽含 bc_cb·u，b 槽含 m2·u
        Self {
            a: m0.add(&bc_cb.mul_by_i()),
            b: ab_ba.add(&m2.mul_by_i()),
            c: ac_ca.add(&m1),
            p: self.p,
        }
    }

    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let ab = self.a.mul(&self.b);
        let s1 = ab.add(&ab);
        let s2 = self.a.sub(&self.b).add(&self.c).sqr();
        let bc = self.b.mul(&self.c);
        let s3 = bc.add(&bc);
        let s4 = self.c.sqr();
        Self {
            a: s0.add(&s3.mul_by_i()),
            b: s1.add(&s4.mul_by_i()),
            c: s1.add(&s2).add(&s3).sub(&s0).sub(&s4),
            p: self.p,
        }
    }

    pub fn inv(&self) -> Self {
        let t0 = self.a.sqr().sub(&self.b.mul(&self.c).mul_by_i());
        let t1 = self.c.sqr().mul_by_i().sub(&self.a.mul(&self.b));
        let t2 = self.b.sqr().sub(&self.a.mul(&self.c));
        let bt2_plus_ct1 = self.b.mul(&t2).add(&self.c.mul(&t1));
        let t = self.a.mul(&t0).add(&bt2_plus_ct1.mul_by_i());
        let t_inv = t.inv();
        Self {
            a: t0.mul(&t_inv),
            b: t1.mul(&t_inv),
            c: t2.mul(&t_inv),
            p: self.p,
        }
    }

    pub fn mul_by_v(&self) -> Self {
        Self {
            a: self.c.mul_by_i(),
            b: self.a,
            c: self.b,
            p: self.p,
        }
    }

    /// Fp6 乘以 Fp2 标量（逐分量乘），用于 mul_by_line 的稠密×标量部分。
    pub fn mul_by_fp2(&self, c: &Fp2Mont) -> Self {
        Self {
            a: self.a.mul(c),
            b: self.b.mul(c),
            c: self.c.mul(c),
            p: self.p,
        }
    }

    /// Fp6 乘以稀疏 Fp6（形如 y1·v + y2·v²，仅 b/c 槽非零），用于 mul_by_line。
    ///
    /// Reason: R-ate 线函数的虚部只占 v·w 和 v²·w 两个槽，用稀疏乘避免
    /// 完整 Fp6 乘法的 6 次 Fp2 mul，降到 5 次。
    pub fn mul_by_sparse_v_v2(&self, y1: &Fp2Mont, y2: &Fp2Mont) -> Self {
        let b0 = self.b.mul(y2).add(&self.c.mul(y1));
        let b1 = self.a.mul(y1).add(&self.c.mul(y2).mul_by_i());
        let b2 = self.a.mul(y2).add(&self.b.mul(y1));
        // v³=u 规约：a 槽贡献的 v³ 项需乘 u（mul_by_i）
        Self {
            a: b0.mul_by_i(),
            b: b1,
            c: b2,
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
