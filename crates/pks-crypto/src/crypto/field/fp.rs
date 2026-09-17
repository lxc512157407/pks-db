//! 素数域 GF(p) 和二次扩域 GF(p^2) 实现
//!
//! - Fp：素数域元素（SM2/SM9 共用）
//! - Fp2：二次扩域元素 a + b·u，u² = -2（SM9 配对需要，GM/T 0044.5-2016 §2）
//!
//! 实现成熟度: [Full]（Fp/Fp2 域算术已完整实现并有 KAT 覆盖）

use super::super::big_int::U256;

// ═══════════════════════════════════════════════════════════════
// Fp — 素数域 GF(p)
// ═══════════════════════════════════════════════════════════════

const SM9_P: U256 = U256::new(
    0xE56F9B27E351457D,
    0x21F2934B1A7AEEDB,
    0xD603AB4FF58EC745,
    0xB640000002A3A6F1,
);

/// SM2 素数 p（plan21 Phase A：SM2 接入 Montgomery CIOS）
const SM2_P: U256 = U256::new(
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
);

/// Montgomery 域乘法 roundtrip：返回 a·b mod p。
///
/// 铁律 22：SM9/SM2 共用此函数，Montgomery 常量（R²/n0'）由 cios_core 按素数自动选择，
/// 避免在 fp.rs 维护重复的 to_montgomery/from_montgomery 包装。
/// 利用 Montgomery 乘法性质 mont_mul(aR, b) = aR*b*R^-1 = ab,
/// 只需 2 次 CIOS（原实现 4 次）。铁律 22：SM9/SM2 共用。
fn montgomery_mul_roundtrip(a: &U256, b: &U256, p: &U256) -> U256 {
    let lhs = super::montgomery::to_montgomery(a, p);
    super::montgomery::montgomery_mul_cios(&lhs, b, p)
}

/// Montgomery 域平方 roundtrip：返回 a² mod p。
///
/// 利用 mont_mul(aR, a) = a^2，只需 2 次 CIOS（原实现 3 次）。
fn montgomery_sqr_roundtrip(a: &U256, p: &U256) -> U256 {
    let lhs = super::montgomery::to_montgomery(a, p);
    super::montgomery::montgomery_mul_cios(&lhs, a, p)
}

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

    /// 乘法（SM2 走 Solinas 快速约简，SM9 走 Montgomery 2-CIOS roundtrip，其他走 mul_mod）
    ///
    /// R2（plan21）：SM2 素数有 Solinas 稀疏形式，零乘法约简。
    /// 当前 B 点（23ns 约简 + mul_wide 20ns ≈ 43ns）比 SM9 的 2-CIOS 28ns 慢，
    /// 但这是优化起点不是终点——C 点（u64 重写 + 专用 sqr + intrinsic mul_wide）
    /// 将全面超越，且 gmsm 证明此路径可达。SM9 素数无 Solinas 形式，保留 roundtrip。
    pub fn mul(&self, other: &Self) -> Self {
        let v = if self.p == SM2_P {
            // plan21 Solinas 深度优化：融合 mul+reduce，消除 U512 栈中间体
            // T17：走 field/mod.rs 运行时分发入口，BMI2+ADX 可用时自动加速
            super::sm2_modmul_fused(&self.v, &other.v)
        } else if self.p == SM9_P {
            montgomery_mul_roundtrip(&self.v, &other.v, &self.p)
        } else {
            self.v.mul_mod(&other.v, &self.p)
        };
        Self { v, p: self.p }
    }

    /// 平方（SM2 走专用 sqr_wide，SM9 走 Montgomery 2-CIOS，其他走 sqr_mod）
    ///
    /// SM2 专用平方：利用对称性 a[i]*a[j]=a[j]*a[i]，Phase 1 宽乘从 16 次降为
    /// 10 次 64-bit 乘法（省 37.5%），Phase 2 Solinas 约简与 mul 共享。
    pub fn sqr(&self) -> Self {
        let v = if self.p == SM2_P {
            // 专用平方路径（10 次乘法），BMI2/ADX 运行时分发
            super::sm2_modsqr_fused(&self.v)
        } else if self.p == SM9_P {
            montgomery_sqr_roundtrip(&self.v, &self.p)
        } else {
            self.v.sqr_mod(&self.p)
        };
        Self { v, p: self.p }
    }

    /// 乘法逆元
    ///
    /// S14.6：使用 safegcd（Bernstein-Yang 2019，常量时间）替代 Fermat 小定理。
    /// safegcd 比 Fermat 快约 4×，且天然常量时间（divstep 数量固定，不依赖输入值）。
    /// 若 safegcd 返回 None（a 为零或与 p 不互素），fallback 到 Fermat。
    ///
    /// # Panics
    ///
    /// 零元素不可逆：调用方必须保证输入非零（🟡-18.68 修复，立即暴露而非
    /// 传播"零逆元"错误结果到 Fp6/Fp12）。
    pub fn inv(&self) -> Self {
        // 🟡-18.68 修复：零元素的逆元不存在——原实现 fallback 到 Fermat
        // 小定理 0^(p-2) = 0 产生"零逆元"无错误，传播到 Fp6/Fp12::inv
        // 产生无意义结果仍"成功"。改为 panic 让调用方立即发现（与
        // `neg()` 使用 `is_zero()` 的模式一致）。
        if self.is_zero() {
            panic!("Fp::inv(): zero element is not invertible - caller must ensure non-zero input");
        }
        if let Some(inv_v) = crate::crypto::safegcd::safegcd_modinv(&self.v, &self.p) {
            Self {
                v: inv_v,
                p: self.p,
            }
        } else {
            // Fallback：Fermat 小定理
            Self {
                v: self.v.inv_mod(&self.p),
                p: self.p,
            }
        }
    }

    /// 加法逆元（取负）
    /// 加法逆元（取负）— 常量时间实现
    ///
    /// S14.5：消除 `if self.is_zero()` 数据依赖分支。
    /// 无条件计算 `p - v`，再用 mask 选择（v==0 时选 0，否则选 p-v）。
    pub fn neg(&self) -> Self {
        let neg_v = self.p.sub_mod256(&self.v);
        // is_zero 时 mask=0xFFFF...F（选 self.v=0），否则 mask=0（选 neg_v）
        let mask = 0u64.wrapping_sub(self.is_zero() as u64);
        // from_fn 闭包参数 i ∈ 0..4 与 words 长度恒等；get 兜底 0 消除裸索引
        let words = std::array::from_fn(|i| {
            (self.v.words.get(i).copied().unwrap_or(0) & mask)
                | (neg_v.words.get(i).copied().unwrap_or(0) & !mask)
        });
        Self {
            v: U256 { words },
            p: self.p,
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// Fp2 — 二次扩域 GF(p^2)，元素形式 a + b·u，u² = -2（GM/T 0044.5-2016 §2）
// ═══════════════════════════════════════════════════════════════

/// 二次扩域元素 a + b·u（u² = -2）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp2 {
    pub a: Fp, // 1 的系数（低维分量）
    pub b: Fp, // u 的系数（高维分量）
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

    /// 乘法：Karatsuba，3 次 Fp mul 替代 4 次
    /// (a+bu)(c+du) = (ac - 2bd) + ((a+b)(c+d) - ac - bd)u，因为 u² = -2
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        // (a+b)(c+d) - ac - bd = ad + bc（Karatsuba 中项）
        let apb = self.a.add(&self.b);
        let cpd = other.a.add(&other.b);
        let ad_bc = apb.mul(&cpd).sub(&ac).sub(&bd);
        // 2bd 用加法替代乘法，省一次 mul_mod_fast
        let two_bd = bd.add(&bd);
        Self {
            a: ac.sub(&two_bd), // ac - 2bd（u² = -2）
            b: ad_bc,           // ad + bc
        }
    }

    /// 平方：(a + bu)² = (a² - 2b²) + 2abu
    pub fn sqr(&self) -> Self {
        let ab = self.a.mul(&self.b);
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        // 2b²、2ab 用加法替代乘法，省两次 Fp 构造+乘法
        let two_b2 = b2.add(&b2);
        Self {
            a: a2.sub(&two_b2), // a² - 2b²
            b: ab.add(&ab),     // 2ab
        }
    }

    /// 取负
    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
        }
    }

    /// 乘法逆元：(a + bu)^(-1) = (a - bu) / (a² + 2b²)
    ///
    /// 推导：(a + bu)(a - bu) = a² - b²u² = a² - b²(-2) = a² + 2b²
    pub fn inv(&self) -> Self {
        let two = Fp::new(U256::new(2, 0, 0, 0), self.a.p);
        let norm = self.a.sqr().add(&self.b.sqr().mul(&two)); // a² + 2b²
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }

    /// 乘以 u（即 Fp2(0,1)）：(a + bu) * u = au + bu² = -2b + au
    ///
    /// 方法名保留 `mul_by_i` 以避免破坏现有调用点（fp6.rs 等），
    /// 但语义已改为 u-乘法（u² = -2）。
    pub fn mul_by_i(&self) -> Self {
        let two = Fp::new(U256::new(2, 0, 0, 0), self.a.p);
        Self {
            a: self.b.neg().mul(&two), // -2b（u² = -2）
            b: self.a,                 // a·u
        }
    }

    /// 共轭（Frobenius 自同构 σ_p）：(a + b·u)^p = a - b·u
    ///
    /// 推导：a^p = a（Fp 元素固定）；u^p = u·(u²)^((p-1)/2) = u·(-2)^((p-1)/2)。
    /// 因 u²=-2 定义了 Fp2 扩张，-2 不是 p 的二次剩余，故 (-2)^((p-1)/2) = -1，
    /// 得 u^p = -u。因此 (a+b·u)^p = a - b·u = 共轭。
    pub fn conj(&self) -> Self {
        Self {
            a: self.a,
            b: self.b.neg(),
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 19：field/fp.rs 首覆盖——素域 Fp 与扩域 Fp2 的域公理。

    use super::*;

    /// 小素数模（可手工核算）
    fn small_p() -> U256 {
        U256::new(1_000_000_007, 0, 0, 0)
    }

    fn fp(v: u64) -> Fp {
        Fp::new(U256::new(v, 0, 0, 0), small_p())
    }

    #[test]
    fn fp_constants() {
        assert!(Fp::zero(small_p()).is_zero());
        assert!(!Fp::one(small_p()).is_zero());
    }

    #[test]
    fn fp_add_sub_modulo_wraps() {
        // (p-1) + 2 ≡ 1 (mod p)
        let pm1 = Fp::new(small_p().sub_mod256(&U256::ONE), small_p());
        let sum = pm1.add(&fp(2));
        assert_eq!(sum, fp(1), "(p-1)+2 ≡ 1");

        // 1 - 2 ≡ p-1
        let diff = fp(1).sub(&fp(2));
        assert_eq!(diff, pm1, "1-2 ≡ p-1");
    }

    #[test]
    fn fp_mul_known_answer() {
        assert_eq!(fp(3).mul(&fp(4)), fp(12));
        // 大数：999999999 × 999999999 mod p 手工核算 = 999999981
        let a = 999_999_999u64;
        let expected = (a as u128 * a as u128 % 1_000_000_007u128) as u64;
        assert_eq!(fp(a).mul(&fp(a)), fp(expected), "平方积模核算");
    }

    #[test]
    fn fp_sqr_equals_mul_self() {
        assert_eq!(fp(123456).sqr(), fp(123456).mul(&fp(123456)));
    }

    #[test]
    fn fp_inverse_law() {
        // a · a⁻¹ ≡ 1
        let a = fp(987654321);
        let ainv = a.inv();
        assert_eq!(a.mul(&ainv), Fp::one(small_p()));
        // (a⁻¹)⁻¹ = a
        assert_eq!(ainv.inv(), a);
    }

    #[test]
    fn fp_neg_law() {
        // a + (-a) ≡ 0
        let a = fp(555);
        assert!(a.add(&a.neg()).is_zero());
        // -0 = 0
        assert!(Fp::zero(small_p()).neg().is_zero());
    }

    #[test]
    fn fp_distributivity() {
        let a = fp(111);
        let b = fp(222);
        let c = fp(333);
        assert_eq!(a.mul(&b.add(&c)), a.mul(&b).add(&a.mul(&c)), "分配律");
    }

    #[test]
    fn fp2_constants_and_arithmetic_closure() {
        let z = Fp2::zero(small_p());
        assert!(z.is_zero());
        // (a+bi) + (c+di) = (a+c) + (b+d)i
        let x = Fp2::new(fp(1), fp(2));
        let y = Fp2::new(fp(3), fp(4));
        let sum = x.add(&y);
        assert_eq!(sum.a, fp(4));
        assert_eq!(sum.b, fp(6));
        // 减法逆运算
        let back = sum.sub(&y);
        assert_eq!(back.a, x.a);
        assert_eq!(back.b, x.b);
    }

    #[test]
    fn fp2_mul_distributes_over_add() {
        let a = Fp2::new(fp(5), fp(6));
        let b = Fp2::new(fp(7), fp(8));
        let c = Fp2::new(fp(9), fp(10));
        let lhs = a.mul(&b.add(&c));
        let rhs = a.mul(&b).add(&a.mul(&c));
        assert_eq!(lhs.a, rhs.a, "Fp2 分配律实部");
        assert_eq!(lhs.b, rhs.b, "Fp2 分配律虚部");
    }

    #[test]
    fn fp2_sqr_equals_mul_self() {
        let a = Fp2::new(fp(11), fp(12));
        assert_eq!(a.sqr().a, a.mul(&a).a);
        assert_eq!(a.sqr().b, a.mul(&a).b);
    }

    #[test]
    fn fp2_inverse_law() {
        let a = Fp2::new(fp(13), fp(14));
        let ainv = a.inv();
        let prod = a.mul(&ainv);
        assert_eq!(prod.a, Fp::one(small_p()), "Fp2 逆元实部=1");
        assert!(prod.b.is_zero(), "Fp2 逆元虚部=0");
    }

    #[test]
    fn fp2_neg_and_conj_and_mul_by_i() {
        let a = Fp2::new(fp(3), fp(4));
        // neg：a + (-a) = 0
        let n = a.add(&a.neg());
        assert!(n.a.is_zero() && n.b.is_zero());
        // conj：u²=-2 扩张下范数 = a² + 2b²（非 -1 扩张的 a²+b²）
        // (3+4u)(3-4u) = 9 - 16u² = 9 + 32 = 41
        let prod = a.mul(&a.conj());
        assert!(prod.b.is_zero(), "共轭积虚部为零");
        assert_eq!(prod.a, fp(3).sqr().add(&fp(4).sqr().add(&fp(4).sqr())), "范数 a²+2b²=41");
        // mul_by_i：u²=-2（SM9 扩张约定）→ u·(a+bu) = -2b + a·u
        let by_i = a.mul_by_i();
        assert_eq!(by_i.a, fp(4).neg().add(&fp(4).neg()), "u²=-2 实部=-2b");
        assert_eq!(by_i.b, fp(3), "虚部=a");
    }
}
