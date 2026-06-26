//! 十二次扩域 GF(p^12) 实现
//!
//! 元素形式 a + b·w，w² = v（即 w⁶ = i）
//! SM9 Tate 配对的目标域。
//!
//! 实现成熟度: [Partial]（域算术已实现，独立 KAT 较少，正确性依赖 SM9 配对链路验证）

use super::super::big_int::U256;
use super::fp::Fp2;
use super::fp6::Fp6;

/// 线函数稀疏表示（R-ate 配对专用）
///
/// SM9 D-type twist 的线函数在 Fp12 中只有 3 个非零 Fp2 分量。
/// 槽位约定（基于 twist ψ(x',y') = (x'/w², y'/w³)）：
///   - `a`: yP 系数 → Fp12.a.a（1 槽），在 eval_line_at_p 中乘以 G1 点 P 的 y 坐标
///   - `b`: 常数项 → Fp12.b.b（v·w 槽），直接使用
///   - `c`: xP 系数 → Fp12.b.c（v²·w 槽），在 eval_line_at_p 中乘以 G1 点 P 的 x 坐标
///
/// 对应 libsmx 的 {c0.c0, c1.c1, c1.c2} 槽位（pks-db 命名：a.a, b.b, b.c）。
#[derive(Clone, Copy, Debug)]
pub struct LineEval {
    /// yP 系数（→ 1 槽 a.a）
    pub a: Fp2,
    /// 常数项（→ v·w 槽 b.b）
    pub b: Fp2,
    /// xP 系数（→ v²·w 槽 b.c）
    pub c: Fp2,
}

/// 十二次扩域元素 a + b·w
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12 {
    pub a: Fp6, // 实部
    pub b: Fp6, // 虚部
}

fn fp6_mul_by_fp2(x: &Fp6, c: &Fp2) -> Fp6 {
    Fp6 {
        a: x.a.mul(c),
        b: x.b.mul(c),
        c: x.c.mul(c),
    }
}

fn fp6_mul_by_sparse_v_v2(x: &Fp6, y1: &Fp2, y2: &Fp2) -> Fp6 {
    let b0 = x.b.mul(y2).add(&x.c.mul(y1));
    let b1 = x.a.mul(y1).add(&x.c.mul(y2).mul_by_i());
    let b2 = x.a.mul(y2).add(&x.b.mul(y1));

    // 稀疏乘数为 y1·v + y2·v²；v³ 项按 v³=u 规约到 Fp2 的 u-乘法。
    Fp6 {
        a: b0.mul_by_i(),
        b: b1,
        c: b2,
    }
}

impl Fp12 {
    /// 零元
    pub fn zero(p: U256) -> Self {
        Self {
            a: Fp6::zero(p),
            b: Fp6::zero(p),
        }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self {
            a: Fp6::one(p),
            b: Fp6::zero(p),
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

    /// 乘法：(a + bw)(c + dw) = (ac + bd·w²) + (ad + bc)w，w² = v
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let t = self.a.add(&self.b);
        let t2 = other.a.add(&other.b);
        let ad_bc = t.mul(&t2).sub(&ac).sub(&bd);

        // bd·w² = bd·v（因 Fp12 = Fp6[w]/(w²-v)）。Fp6 元素 (x,y,z) 乘以 v 得
        // (z·u, x, y)，因为 v³ = u（Fp6 = Fp2[v]/(v³-u)），所以 v²·v = u。
        // Fp2 元素 c 乘以 u：c·u = -2·c.b + c.a·u（u²=-2），即 mul_by_i()。
        let bd_v = Fp6 {
            a: bd.c.mul_by_i(),
            b: bd.a,
            c: bd.b,
        };

        Self {
            a: ac.add(&bd_v),
            b: ad_bc,
        }
    }

    /// 乘法逆元：(a + bw)^(-1) = (a - bw) / (a² - b²·v)
    pub fn inv(&self) -> Self {
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        // b²·v：Fp6 元素乘以 v，得 (z·u, x, y)
        let b2_v = Fp6 {
            a: b2.c.mul_by_i(),
            b: b2.a,
            c: b2.b,
        };
        let norm = a2.sub(&b2_v);
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }

    /// Fp12 平方 — Chung-Hasan SQR3 算法
    pub fn sqr(&self) -> Self {
        let s0 = self.a.sqr();
        let ab = self.a.mul(&self.b);
        let s1 = ab.add(&ab); // 2ab
        let s2 = self.b.sqr();
        // s2·w² = s2·v（Fp12 = Fp6[w]/(w²-v)）。Fp6(x,y,z)·v = (z·u, x, y)，
        // 因为 v³ = u；Fp2 元素 z 乘以 u（u²=-2）即 mul_by_i()。
        let s2_v = Fp6 {
            a: s2.c.mul_by_i(),
            b: s2.a,
            c: s2.b,
        };
        Self {
            a: s0.add(&s2_v),
            b: s1,
        }
    }

    /// Frobenius 自同构：x → x^p（用于 Final Exponentiation）
    pub fn frobenius(&self) -> Self {
        let p = self.a.a.a.p;
        self.pow(&p)
    }

    /// U256 指数幂运算：self^exp
    pub fn pow(&self, exp: &U256) -> Self {
        let p = self.a.a.a.p;
        let mut result = Self::one(p);
        let mut base = *self;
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

    /// U512 指数幂运算：self^exp，exp 为 512-bit 大数
    pub fn pow_u512(&self, exp: &super::super::big_int::U512) -> Self {
        let p = self.a.a.a.p;
        let mut result = Self::one(p);
        let mut base = *self;
        for i in 0..512 {
            if exp.bit(i) {
                result = result.mul(&base);
            }
            base = base.sqr();
        }
        result
    }

    /// 乘以稀疏线函数（R-ate Miller loop 核心运算）
    ///
    /// LineEval 仅占 `a.a`、`b.b`、`b.c` 三个 Fp2 槽位，直接按稀疏形状展开，
    /// 避免构造完整 Fp12 后触发三次全量 Fp6 乘法。
    pub fn mul_by_line(&self, l: &LineEval) -> Self {
        let ac = fp6_mul_by_fp2(&self.a, &l.a);
        let bd = fp6_mul_by_sparse_v_v2(&self.b, &l.b, &l.c);
        let ad = fp6_mul_by_sparse_v_v2(&self.a, &l.b, &l.c);
        let bc = fp6_mul_by_fp2(&self.b, &l.a);

        // Fp12 中 w²=v，故实部需要把 bd 额外乘以 v：
        // (x,y,z)·v = (z·u, x, y)，其中 Fp2 的 u-乘法由 mul_by_i 表示。
        let bd_v = Fp6 {
            a: bd.c.mul_by_i(),
            b: bd.a,
            c: bd.b,
        };

        Self {
            a: ac.add(&bd_v),
            b: ad.add(&bc),
        }
    }

    /// u128 指数幂运算：self^exp，用于最终幂指数的 SM9 特定分解常量
    pub fn pow_u128(&self, exp: u128) -> Self {
        let p = self.a.a.a.p;
        let mut result = Self::one(p);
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

    /// Fp12 共轭（Fp6 上的二次扩张共轭）：(a + b·w) → (a - b·w)
    ///
    /// 数学等价：等于 6 次 Frobenius（x^{p^6}）。
    /// Reason: Fp6 是 Fp12 的 p^6 固定子域，故 x^{p^6} 把 Fp6 元素固定，
    /// 而 w^{p^6} = -w（因 w²=v, v^{p^6}=v, 故 w^{p^6}²=v 得 w^{p^6}=±w，
    /// 取负号因为 Frobenius 在 2 次扩张上诱导共轭）。
    pub fn conj(&self) -> Self {
        Self {
            a: self.a,
            b: self.b.neg(),
        }
    }

    /// 1 次 Frobenius 自同构 x → x^p（最终幂指数专用便捷别名）
    #[inline]
    pub fn frobenius_p(&self) -> Self {
        self.frobenius()
    }

    /// 2 次 Frobenius 自同构 x → x^{p²}
    ///
    /// Reason: Frobenius 在 Fp12 上是 x → x^p 的环同态，可叠加。
    /// x^{p²} 不能简单展开为 Fp6/Fp2 系数变换（需要 Frobenius 常量），
    /// 故朴素调用 frobenius 两次，等价但稍慢。
    #[inline]
    pub fn frobenius_p2(&self) -> Self {
        self.frobenius().frobenius()
    }

    /// 3 次 Frobenius 自同构 x → x^{p³}
    #[inline]
    pub fn frobenius_p3(&self) -> Self {
        let p1 = self.frobenius();
        let p2 = p1.frobenius();
        p2.frobenius()
    }
}
