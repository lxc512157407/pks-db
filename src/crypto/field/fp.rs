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

const SM9_MONT_R2: U256 = U256::new(
    0x27DEA312B417E2D2,
    0x88F8105FAE1A5D3F,
    0xE479B522D6706E7B,
    0x2EA795A656F62FBD,
);

fn sm9_to_montgomery(x: &U256) -> U256 {
    super::montgomery::montgomery_mul_cios(x, &SM9_MONT_R2, &SM9_P)
}

fn sm9_montgomery_mul_roundtrip(a: &U256, b: &U256) -> U256 {
    let lhs = sm9_to_montgomery(a);
    let rhs = sm9_to_montgomery(b);
    let product = super::montgomery::montgomery_mul_cios(&lhs, &rhs, &SM9_P);
    super::montgomery::from_montgomery(&product, &SM9_P)
}

fn sm9_montgomery_sqr_roundtrip(a: &U256) -> U256 {
    let x = sm9_to_montgomery(a);
    let square = super::montgomery::montgomery_sqr_cios(&x, &SM9_P);
    super::montgomery::from_montgomery(&square, &SM9_P)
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

    /// 乘法
    pub fn mul(&self, other: &Self) -> Self {
        let v = if self.p == SM9_P {
            sm9_montgomery_mul_roundtrip(&self.v, &other.v)
        } else {
            self.v.mul_mod(&other.v, &self.p)
        };
        Self { v, p: self.p }
    }

    /// 平方
    pub fn sqr(&self) -> Self {
        let v = if self.p == SM9_P {
            sm9_montgomery_sqr_roundtrip(&self.v)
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
    pub fn inv(&self) -> Self {
        if let Some(inv_v) = crate::crypto::safegcd::safegcd_modinv(&self.v, &self.p) {
            Self {
                v: inv_v,
                p: self.p,
            }
        } else {
            // Fallback：Fermat 小定理（仅在 safegcd 失败时，如 a=0）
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
        let words = std::array::from_fn(|i| (self.v.words[i] & mask) | (neg_v.words[i] & !mask));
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
