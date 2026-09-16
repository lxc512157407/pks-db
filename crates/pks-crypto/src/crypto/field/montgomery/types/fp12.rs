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

    /// Cyclotomic subgroup square for Fp12 elements after final-exp easy part.
    ///
    /// Layout mapping follows the common Fp12-over-Fp6 formula used by snarkVM/arkworks-style
    /// towers: `Fp12 = c0 + c1*w`, `Fp6 = c0 + c1*v + c2*v²`, with the coefficient order
    /// `(z0,z4,z3,z2,z1,z5) = (a.a,a.b,a.c,b.a,b.b,b.c)`.
    ///
    /// Important: this formula is only algebraically equivalent to ordinary square inside the
    /// cyclotomic/unitary subgroup. Do not use it as a general `sqr()` replacement.
    pub fn cyclotomic_sqr(&self) -> Self {
        let mut z0 = self.a.a;
        let mut z4 = self.a.b;
        let mut z3 = self.a.c;
        let mut z2 = self.b.a;
        let mut z1 = self.b.b;
        let mut z5 = self.b.c;

        // t0 + t1*y = (z0 + z1*y)^2
        let mut tmp = z0.mul(&z1);
        let t0 = z0
            .add(&z1)
            .mul(&z0.add(&z1.mul_by_i()))
            .sub(&tmp)
            .sub(&tmp.mul_by_i());
        let t1 = tmp.add(&tmp);

        // t2 + t3*y = (z2 + z3*y)^2
        tmp = z2.mul(&z3);
        let t2 = z2
            .add(&z3)
            .mul(&z2.add(&z3.mul_by_i()))
            .sub(&tmp)
            .sub(&tmp.mul_by_i());
        let t3 = tmp.add(&tmp);

        // t4 + t5*y = (z4 + z5*y)^2
        tmp = z4.mul(&z5);
        let t4 = z4
            .add(&z5)
            .mul(&z4.add(&z5.mul_by_i()))
            .sub(&tmp)
            .sub(&tmp.mul_by_i());
        let t5 = tmp.add(&tmp);

        // A block
        z0 = t0.sub(&z0);
        z0 = z0.add(&z0);
        let c0c0 = z0.add(&t0);

        z1 = t1.add(&z1);
        z1 = z1.add(&z1);
        let c1c1 = z1.add(&t1);

        // B block
        tmp = t5.mul_by_i();
        z2 = tmp.add(&z2);
        z2 = z2.add(&z2);
        let c1c0 = z2.add(&tmp);

        z3 = t4.sub(&z3);
        z3 = z3.add(&z3);
        let c0c2 = z3.add(&t4);

        // C block
        z4 = t2.sub(&z4);
        z4 = z4.add(&z4);
        let c0c1 = z4.add(&t2);

        z5 = t3.add(&z5);
        z5 = z5.add(&z5);
        let c1c2 = z5.add(&t3);

        Self {
            a: Fp6Mont {
                a: c0c0,
                b: c0c1,
                c: c0c2,
                p: self.p,
            },
            b: Fp6Mont {
                a: c1c0,
                b: c1c1,
                c: c1c2,
                p: self.p,
            },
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

    /// 🔴-1 修复（09-crypto 审计）：U256 指数模幂，固定 256 轮 + 常量时间选择。
    ///
    /// 原实现 `if (exp_bit) { result = result.mul(&base) }` 让 Fp12 全量乘是否执行
    /// 由指数位决定——构成时序侧信道，泄漏指数的汉明重量。修复为每轮无条件计算
    /// 乘积，再用 `Fp12Mont::select` 按指数位做 ct-select，全程无分支。
    /// （Montgomery 域内 mul/sqr，无 roundtrip。）
    pub fn pow(&self, exp: &U256) -> Self {
        let mut result = Self::one(self.p);
        let mut base = *self;
        for i in 0..256 {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            // i < 256 → word_idx ≤ 3 恒在界内；get 兜底 0 消除裸索引
            let bit = ((exp.words.get(word_idx).copied().unwrap_or(0)) >> bit_idx) & 1;
            // 无条件计算乘积，再按 bit 做 ct-select（不再用 if 分支）
            let product = result.mul(&base);
            let mask = 0u64.wrapping_sub(bit); // bit=1 → 全 1，bit=0 → 全 0
            result = Self::select(&product, &result, mask);
            base = base.sqr();
        }
        result
    }

    /// GT cyclotomic subgroup 幂运算（2-bit 窗口法）。
    ///
    /// **前置条件**：`self` 必须落在 GT/cyclotomic subgroup（即 final_exp easy
    /// part 输出或另一 GT 元素）。此条件下平方可用 `cyclotomic_sqr()` 替代普通
    /// `sqr()`，约省一半 Fp6 乘法。对任意 Fp12 元素调用本函数会得到**错误结果**。
    ///
    /// 算法：从高位到低位扫描，2-bit 窗口预计算 f¹、f²、f³，每 2 bit 做 2 次
    /// cyclotomic_sqr + 至多 1 次 mul，相比朴素 square-and-multiply 约 1.5-2x 加速。
    #[allow(clippy::cognitive_complexity)]
    // 密码学核心算法：指数运算包含多层条件分支（窗口预计算/循环展开/特殊值处理），拆分会破坏算法完整性
    /// 🔴-1 修复（09-crypto 审计）：1-bit 固定轮次 + 常量时间选择的 cyclotomic 模幂。
    ///
    /// **前置条件**：`self` 必须落在 GT/cyclotomic subgroup（即 final_exp easy
    /// part 输出或另一 GT 元素）。此条件下平方可用 `cyclotomic_sqr()` 替代普通
    /// `sqr()`，约省一半 Fp6 乘法。对任意 Fp12 元素调用本函数会得到**错误结果**。
    ///
    /// 🔴-1 修复说明：原实现是 2-bit 窗口法（预计算 f¹f²f³ + MSB 扫描 + `match
    /// window` 分支），含两处时序泄漏——MSB 扫描迭代数泄漏指数位长度、`match`
    /// 分支泄漏窗口值（汉明重量/位模式）。
    ///
    /// 修复权衡：2-bit 窗口法的常量时间化需要 4-to-1 ct-mux + 跨对的 current
    /// 重算，逻辑复杂且证明困难（曾尝试的版本数学不正确）。改用**与 `pow` 同构
    /// 的 1-bit 固定 256 轮 + ct-select**，仅保留 `cyclotomic_sqr` 带来的平方加速
    /// （约 2x），放弃 2-bit 窗口的额外 mul 减半。这是安全性优先的正确取舍：
    ///   - 每轮无条件 cyclotomic_sqr（加速保留）
    ///   - 每轮无条件计算 result·base，再按指数位 ct-select（无分支）
    ///   - 总轮数恒为 256（不随指数值变化）
    pub fn cyclotomic_pow(&self, exp: &U256) -> Self {
        let mut result = Self::one(self.p);
        let mut base = *self;
        for i in 0..256 {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            // i < 256 → word_idx ≤ 3 恒在界内；get 兜底 0 消除裸索引
            let bit = ((exp.words.get(word_idx).copied().unwrap_or(0)) >> bit_idx) & 1;
            // 无条件计算乘积，再按 bit 做 ct-select（不再用 if/match 分支）
            let product = result.mul(&base);
            let mask = 0u64.wrapping_sub(bit); // bit=1 → 全 1，bit=0 → 全 0
            result = Self::select(&product, &result, mask);
            // 平方用 cyclotomic_sqr（GT subgroup 内合法，约省一半 Fp6 乘法）
            base = base.cyclotomic_sqr();
        }
        result
    }

    /// 🔴-1 修复（09-crypto 审计）：u128 指数模幂，固定 128 轮 + 常量时间选择。
    ///
    /// 原实现用 `while n > 0 { if n & 1 { result.mul(...) } n >>= 1 }`：
    ///   1. 循环次数 = floor(log2(n))+1，泄漏指数位长度
    ///   2. `if n & 1` 分支让 mul 是否执行由指数位决定，泄漏汉明重量
    ///
    /// 修复为固定 128 轮 + ct-select，与 `pow` 同构（仅位宽 128 而非 256）。
    pub fn pow_u128(&self, exp: u128) -> Self {
        let mut result = Self::one(self.p);
        let mut base = *self;
        for i in 0..128 {
            let bit = ((exp >> i) & 1) as u64;
            let product = result.mul(&base);
            let mask = 0u64.wrapping_sub(bit); // bit=1 → 全 1，bit=0 → 全 0
            result = Self::select(&product, &result, mask);
            base = base.sqr();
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

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// 测试用素域 p（小素数便于手算验证：2^61 - 1 梅森素数）
    fn test_p() -> U256 {
        U256::from_bytes_be(&{
            let mut b = [0u8; 32];
            b[24] = 0x1F; // 2^61-1 = 0x1FFF_FFFF_FFFF_FFFF... 起始位
            b[25..32].copy_from_slice(&[0xFF; 7]);
            b
        })
        .expect("p")
    }

    fn small(x: u32) -> U256 {
        U256::from_bytes_be(&{
            let mut b = [0u8; 32];
            b[28..32].copy_from_slice(&x.to_be_bytes());
            b
        })
        .expect("u256")
    }

    fn fp12_from_ints(a0: u32, a1: u32, b0: u32, b1: u32, p: U256) -> Fp12Mont {
        let fp2_a = Fp2Mont::new(small(a0), small(a1), p.clone());
        let fp2_b = Fp2Mont::new(small(b0), small(b1), p.clone());
        let fp2_c = Fp2Mont::new(small(0), small(0), p.clone());
        let fp6_a = Fp6Mont::new(
            fp2_a.to_u256_pair(),
            fp2_b.to_u256_pair(),
            fp2_c.to_u256_pair(),
            p.clone(),
        );
        let fp6_b = Fp6Mont::new(
            fp2_c.to_u256_pair(),
            fp2_c.to_u256_pair(),
            fp2_c.to_u256_pair(),
            p.clone(),
        );
        Fp12Mont::from_fp6(fp6_a, fp6_b, p)
    }

    /// 加法交换律：(x + y) == (y + x)
    #[test]
    fn fp12_add_commutative() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        let y = fp12_from_ints(13, 17, 19, 23, p.clone());
        assert_eq!(x.add(&y), y.add(&x), "加法交换律");
    }

    /// 零元：x + zero == x
    #[test]
    fn fp12_additive_identity() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        let zero = Fp12Mont::zero(p);
        assert_eq!(x.add(&zero), x, "x + 0 = x");
    }

    /// 加法逆元：x + (-x) == 0
    #[test]
    fn fp12_additive_inverse() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        let zero = Fp12Mont::zero(p);
        assert_eq!(x.add(&x.neg()), zero, "x + (-x) = 0");
    }

    /// 减法自消：x - x == 0
    #[test]
    fn fp12_sub_self_is_zero() {
        let p = test_p();
        let x = fp12_from_ints(9, 8, 7, 6, p.clone());
        let zero = Fp12Mont::zero(p);
        assert_eq!(x.sub(&x.clone()), zero);
    }

    /// 乘法单位元：one · x == x（one 为乘法幺元）
    #[test]
    fn fp12_multiplicative_identity() {
        let p = test_p();
        let one = Fp12Mont::one(p.clone());
        let x = fp12_from_ints(3, 5, 7, 11, p);
        assert_eq!(one.mul(&x), x, "1 · x = x");
    }

    /// 乘法交换律
    #[test]
    fn fp12_mul_commutative() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        let y = fp12_from_ints(13, 17, 19, 23, p.clone());
        assert_eq!(x.mul(&y), y.mul(&x), "乘法交换律");
    }

    /// 乘法对加法分配律：x·(y+z) == x·y + x·z
    #[test]
    fn fp12_distributive() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        let y = fp12_from_ints(13, 17, 19, 23, p.clone());
        let z = fp12_from_ints(29, 31, 37, 41, p.clone());
        let lhs = x.mul(&y.add(&z));
        let rhs = x.mul(&y).add(&x.mul(&z));
        assert_eq!(lhs, rhs, "分配律");
    }

    /// 平方与乘法一致：x² == x·x
    #[test]
    fn fp12_sqr_equals_mul_self() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        assert_eq!(x.sqr(), x.mul(&x.clone()), "x² = x·x");
    }

    /// 乘法逆元：x · x⁻¹ == one（x ≠ 0）
    #[test]
    fn fp12_multiplicative_inverse() {
        let p = test_p();
        let one = Fp12Mont::one(p.clone());
        let x = fp12_from_ints(3, 5, 7, 11, p);
        let x_inv = x.inv();
        assert_eq!(x.mul(&x_inv), one, "x · x⁻¹ = 1");
    }

    /// 共轭与 Frobenius：conj(x)·x == 范数（在子域）；此处锁 conj 幂等性 conj(conj(x)) == x
    #[test]
    fn fp12_conjugate_involution() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        assert_eq!(x.conj().conj(), x, "共轭二次幂等");
    }

    /// 小指数幂：x^0 == one，x^1 == x，x^2 == x·x
    #[test]
    fn fp12_pow_small_exponents() {
        let p = test_p();
        let one = Fp12Mont::one(p.clone());
        let x = fp12_from_ints(3, 5, 7, 11, p.clone());
        assert_eq!(x.pow(&small(0)), one, "x^0 = 1");
        assert_eq!(x.pow(&small(1)), x.clone(), "x^1 = x");
        assert_eq!(x.pow(&small(2)), x.mul(&x.clone()), "x^2 = x·x");
    }

    /// to_u256_pair 与 from_fp6 构造往返：分量保真
    #[test]
    fn fp12_to_u256_pair_fidelity() {
        let p = test_p();
        let x = fp12_from_ints(3, 5, 7, 11, p);
        let (a, _b) = x.to_u256_pair();
        // a 分量第一坐标应为 small(3) 形态（经 Montgomery 逆变换还原后）
        assert_eq!(a.0.0, small(3), "a.0.0 分量保真");
        assert_eq!(a.0.1, small(5), "a.0.1 分量保真");
    }

    /// p() 访问器返回构造时的素域
    #[test]
    fn fp12_p_accessor() {
        let p = test_p();
        let x = Fp12Mont::zero(p.clone());
        assert_eq!(x.p(), p);
    }
}
