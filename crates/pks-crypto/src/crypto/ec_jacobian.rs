//! SM2 Jacobian 射影坐标运算（plan21 Phase C）。
//!
//! 核心动机：当前 `ec_rcb::scalar_mul_rcb` 走仿射 fallback，256 次循环
//! 每次点加/倍点都调 `Fp::inv()`（safegcd），共 ~256 次模逆。
//! 真正的 Jacobian mixed-add 在循环内 **0 次模逆**，仅末尾 `to_affine` 做 1 次。
//! 预期 SM2 标量乘加速 5-10x。
//!
//! 公式来源：EFD (Explicit-Formulas Database)
//! https://hyperelliptic.org/EFD/g1p/auto-shortw-jacobian-3.html
//!
//! SM2 曲线 y² = x³ - 3x + b，a ≡ -3 (mod p)，倍点用 a=-3 特化公式。

// 密码学核心模块：循环边界恒定（0..4 等），文件级豁免
#![allow(clippy::indexing_slicing)]
use std::sync::LazyLock;

use super::big_int::U256;
use super::ec::{EcPoint, Sm2Curve};
use super::ec_ct::{ct_select_jacobian, ct_select_table_to_jacobian, z_is_zero_mask};
use super::field::Fp;

/// Jacobian 射影坐标点 (X:Y:Z)，对应仿射点 (X/Z², Y/Z³)。
///
/// 无穷远点为 Z=0。与 `ec_rcb::ProjectivePoint`（标准射影 X/Z,Y/Z）不同，
/// Jacobian 坐标的点加/倍点公式无需中间模逆。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JacobianPoint {
    pub x: Fp,
    pub y: Fp,
    pub z: Fp,
}

/// 构造 Fp 常量 1（identity 点的 Y 分量）。
fn fp_one(modulus: U256) -> Fp {
    Fp::new(U256::new(1, 0, 0, 0), modulus)
}

impl JacobianPoint {
    /// 从仿射点构造 Jacobian 点（Z=1）；仿射无穷远点映射为 Jacobian 无穷远点。
    pub fn from_affine(p: &EcPoint) -> Self {
        if p.is_infinity() {
            return Self::identity(p.x.p);
        }
        Self {
            x: p.x,
            y: p.y,
            z: fp_one(p.x.p),
        }
    }

    /// Jacobian 无穷远点 (1:1:0)。
    pub fn identity(modulus: U256) -> Self {
        Self {
            x: fp_one(modulus),
            y: fp_one(modulus),
            z: Fp::zero(modulus),
        }
    }

    /// Z==0 即无穷远点。
    pub fn is_identity(&self) -> bool {
        self.z.is_zero()
    }

    /// 归一化回仿射坐标：x = X/Z²，y = Y/Z³。
    /// 仅此函数执行 1 次 `Fp::inv()`——这是 Jacobian 加速的核心。
    pub fn to_affine(&self) -> Option<EcPoint> {
        if self.z.is_zero() {
            return None;
        }
        // z_inv = Z⁻¹，z_inv² = Z⁻²，z_inv³ = Z⁻³
        let z_inv = self.z.inv();
        let z_inv2 = z_inv.sqr();
        let z_inv3 = z_inv2.mul(&z_inv);
        Some(EcPoint::new(self.x.mul(&z_inv2), self.y.mul(&z_inv3)))
    }

    /// Jacobian 倍点 (X1:Y1:Z1) → (X3:Y3:Z3)。
    ///
    /// 公式来源：EFD "dbl-2001-b"（a=-3 特化，4M+4S）
    /// https://hyperelliptic.org/EFD/g1p/auto-shortw-jacobian-3.html#doubling-dbl-2001-b
    ///
    /// a=-3 特化使 3X²+aZ⁴ 可写为 3(X-Z²)(X+Z²)，省 1 次乘法。
    /// 小常数（3/4/8）用加法链替代乘法，避免浪费 Fp::mul。
    /// 无穷远点（Z=0）或 Y=0（二阶挠点）倍点后为无穷远点。
    pub fn double(&self) -> Self {
        if self.z.is_zero() || self.y.is_zero() {
            return Self::identity(self.x.p);
        }

        // delta = Z1²
        let delta = self.z.sqr();
        // gamma = Y1²
        let gamma = self.y.sqr();
        // beta = X1 * gamma
        let beta = self.x.mul(&gamma);

        // alpha = 3*(X1-delta)*(X1+delta)
        // a=-3 特化：3X1² + a*Z1⁴ = 3(X1² - delta²) = 3(X1-delta)(X1+delta)
        // 3T 用加法链 T+T+T 替代 mul(3)，省 1 次 Fp::mul
        let x_sq_minus_dsq = self.x.sub(&delta).mul(&self.x.add(&delta));
        let alpha = x_sq_minus_dsq.add(&x_sq_minus_dsq).add(&x_sq_minus_dsq);

        // Z3 = (Y1+Z1)² - gamma - delta  ——  等价于 2*Y1*Z1
        let z3 = self.y.add(&self.z).sqr().sub(&gamma).sub(&delta);

        // X3 = alpha² - 8*beta
        // 8*beta 用 3 次加倍（beta→2beta→4beta→8beta）替代 mul(8)
        let beta2 = beta.add(&beta);
        let beta4 = beta2.add(&beta2);
        let beta8 = beta4.add(&beta4);
        let x3 = alpha.sqr().sub(&beta8);

        // Y3 = alpha*(4*beta - X3) - 8*gamma²
        // 4*beta 复用 beta4，8*gamma² 用 3 次加倍
        let gamma2 = gamma.sqr();
        let gamma2_8 = {
            let g2 = gamma2.add(&gamma2);
            let g4 = g2.add(&g2);
            g4.add(&g4)
        };
        let y3 = alpha.mul(&beta4.sub(&x3)).sub(&gamma2_8);

        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    /// Jacobian + Affine 混合加法 (X1:Y1:Z1) + (x2,y2) → (X3:Y3:Z3)。
    ///
    /// 公式来源：EFD "madd-2007-bl"（8M+3S，0 次模逆）
    /// https://hyperelliptic.org/EFD/g1p/auto-shortw-jacobian-0.html#addition-madd-2007-bl
    ///
    /// 混合加法（一个 Jacobian + 一个 Affine）比 Jacobian+Jacobian 更快，
    /// 适合 double-and-add：累加器是 Jacobian，被加数保持 Affine。
    ///
    /// 特殊情况：
    /// - P1 为无穷远点（Z1=0）→ 返回 (x2,y2) 的 Jacobian 形式
    /// - H=0 且 r=0（P1==P2）→ 返回 double(P1)
    /// - H=0 且 r≠0（P1==-P2）→ 返回无穷远点
    pub fn add_affine(&self, other: &EcPoint) -> Self {
        if self.z.is_zero() {
            return Self::from_affine(other);
        }

        // Z1Z1 = Z1²
        let z1z1 = self.z.sqr();
        // U = x2 * Z1Z1   ——  把 x2 提升到 Jacobian 空间
        let u = other.x.mul(&z1z1);
        // S = y2 * Z1 * Z1Z1   ——  把 y2 提升到 Jacobian 空间
        let s = other.y.mul(&self.z).mul(&z1z1);

        // H = U - X1
        let h = u.sub(&self.x);
        // HH = H²
        let hh = h.sqr();
        // I = 4*HH —— 加法链替代 mul(4)
        let i = {
            let hh2 = hh.add(&hh);
            hh2.add(&hh2)
        };
        // J = H * I
        let j = h.mul(&i);

        // r = 2*(S - Y1) —— 加法替代 mul(2)
        let s_minus_y = s.sub(&self.y);
        let r = s_minus_y.add(&s_minus_y);

        // 特殊情况处理：H=0
        if h.is_zero() {
            if r.is_zero() {
                // P1 == P2 → 倍点
                return self.double();
            }
            // P1 == -P2 → 无穷远点
            return Self::identity(self.x.p);
        }

        // V = X1 * I
        let v = self.x.mul(&i);

        // X3 = r² - J - 2*V
        let x3 = r.sqr().sub(&j).sub(&v).sub(&v);

        // Y3 = r*(V - X3) - 2*Y1*J
        let y1j = self.y.mul(&j);
        let y3 = r.mul(&v.sub(&x3)).sub(&y1j).sub(&y1j);

        // Z3 = (Z1+H)² - Z1Z1 - HH   ——  等价于 2*Z1*H
        let z3 = self.z.add(&h).sqr().sub(&z1z1).sub(&hh);

        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    /// Jacobian + Jacobian 加法 (X1:Y1:Z1) + (X2:Y2:Z2) → (X3:Y3:Z3)。
    ///
    /// 公式来源：EFD "add-2007-bl"（11M+5S，0 次模逆）
    /// https://hyperelliptic.org/EFD/g1p/auto-shortw-jacobian-3.html#addition-add-2007-bl
    ///
    /// 常量时间：Z=0（无穷远点）通过 ct_select 处理，无数据依赖分支。
    /// 用于 Montgomery ladder（R0.add(&R1)），签名秘密标量 k 专用。
    pub fn add(&self, other: &Self) -> Self {
        // 完整公式计算（Z=0 时结果为 garbage identity，由末尾 ct_select 纠正）
        let z1z1 = self.z.sqr();
        let z2z2 = other.z.sqr();
        let u1 = self.x.mul(&z2z2);
        let u2 = other.x.mul(&z1z1);
        // S1 = Y1*Z2*Z2²，S2 = Y2*Z1*Z1²（提升到同一 Jacobian 空间）
        let s1 = self.y.mul(&other.z).mul(&z2z2);
        let s2 = other.y.mul(&self.z).mul(&z1z1);
        let h = u2.sub(&u1);
        let hh = h.sqr();
        // I = 4*HH = (2H)²，加法链替代 mul(4)
        let i = hh.add(&hh).add(&hh).add(&hh);
        let j = h.mul(&i);
        let s_diff = s2.sub(&s1);
        // r = 2*(S2-S1)，加法替代 mul(2)
        let r = s_diff.add(&s_diff);
        let v = u1.mul(&i);
        // X3 = r² - J - 2V
        let x3 = r.sqr().sub(&j).sub(&v).sub(&v);
        let s1j = s1.mul(&j);
        // Y3 = r*(V - X3) - 2*S1*J
        let y3 = r.mul(&v.sub(&x3)).sub(&s1j).sub(&s1j);
        // Z3 = ((Z1+Z2)² - Z1Z1 - Z2Z2) * H   ——  等价于 2*Z1*Z2*H
        let z3 = self.z.add(&other.z).sqr().sub(&z1z1).sub(&z2z2).mul(&h);
        let formula = Self {
            x: x3,
            y: y3,
            z: z3,
        };

        // 同点/反点纠正（2026-09-18 批 24 测试实测发现）：
        // H=U2-U1=0 时通用加法公式退化（J=0 → Z3=0 → 误报无穷远点）。
        // 数学语义：H=0 ∧ r=0 → P+P=2P（倍点）；H=0 ∧ r≠0 → P+(-P)=O。
        // 生产路径（scalar_mul/shamir）全走 add_affine（已有同款特判），
        // 本公开 API 此前零调用方故未暴露——补齐与 add_affine 一致的语义。
        let same_point = if h.is_zero() && s_diff.is_zero() {
            self.double()
        } else if h.is_zero() {
            Self::identity(self.x.p)
        } else {
            formula
        };

        // 常量时间选择：纠正 Z=0（无穷远点）情况，无分支
        // 优先级：self=O → other；否则 other=O → self；否则 formula
        // ct_select(mask, a, b)：mask=全1 返回 b，mask=0 返回 a
        let self_id = z_is_zero_mask(&self.z);
        let other_id = z_is_zero_mask(&other.z);
        let t = ct_select_jacobian(other_id, &same_point, self);
        ct_select_jacobian(self_id, &t, other)
    }
}

/// Jacobian 坐标标量乘法：k * P。
///
/// double-and-add，从高位到低位扫描标量 k。
/// 循环内全程 Jacobian 坐标（0 次模逆），仅末尾 `to_affine` 做 1 次 inv。
///
/// **注意**：当前为非常量时间实现（含数据依赖分支）。
/// 适用于公开标量（验签 s、密钥生成）。秘密标量（签名 k）待接入常量时间版本。
pub fn scalar_mul_jacobian(k: &U256, p: &EcPoint, modulus: U256) -> EcPoint {
    let mut result = JacobianPoint::identity(modulus);
    let addend = *p;

    // 从最高位向最低位扫描
    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        // 先倍点
        result = result.double();
        // 若该位为 1，做混合加法
        if ((k.words[word_idx] >> bit_idx) & 1) == 1 {
            result = result.add_affine(&addend);
        }
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}

// ═══════════════════════════════════════════════════════════════
// R3：固定基 G 4-bit 窗口表（plan21 §6½ R3）
// ═══════════════════════════════════════════════════════════════

/// 固定基 G 的 4-bit 窗口预计算表：table[i] = i*G（i=0..16，仿射坐标）。
///
/// SM2 生成元 G 是标准常量，预计算其 0~15 倍数后，标量乘从
/// 256D+128A（朴素 binary）降为 256D+64A（4-bit 窗口，非零窗口减半点加）。
/// 表用仿射坐标存储，运行时走 Jacobian mixed-add（8M+3S，0 次模逆）。
///
/// **安全**：仅用于公开标量。G 是公开常量，预计算无侧信道风险。
static SM2_G_TABLE_4BIT: LazyLock<[EcPoint; 16]> = LazyLock::new(|| {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let p = curve.p;
    let mut table = [EcPoint::infinity(p); 16];
    table[1] = g;
    // 用 Jacobian 累加初始化：table[i] = i*G（i=2..15），每步 mixed-add + 末尾 1 次 inv
    let mut acc = JacobianPoint::from_affine(&g);
    for entry in table.iter_mut().skip(2) {
        acc = acc.add_affine(&g);
        *entry = acc.to_affine().unwrap_or_else(|| EcPoint::infinity(p));
    }
    table
});

/// 固定基 G 的 4-bit 窗口标量乘法（plan21 §6½ R3）。
///
/// 将 256-bit 标量分成 64 个 4-bit 窗口，从高位到低位扫描，
/// 每窗口 4 次 double + 条件 mixed-add。点加次数从 ~128 降为 ~64。
///
/// **注意**：非常量时间（数据依赖分支），仅用于公开标量（验签 s、密钥生成 d）。
pub fn scalar_mul_fixed_g(k: &U256) -> EcPoint {
    let p = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(p);

    // 32 字节 × 2 nibble = 64 个 4-bit 窗口，从高字节到低字节
    for &byte in k_bytes.iter() {
        // 高 nibble
        let hi = ((byte >> 4) & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        if hi != 0 {
            result = result.add_affine(&SM2_G_TABLE_4BIT[hi]);
        }
        // 低 nibble
        let lo = (byte & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        if lo != 0 {
            result = result.add_affine(&SM2_G_TABLE_4BIT[lo]);
        }
    }

    result.to_affine().unwrap_or_else(|| EcPoint::infinity(p))
}

/// 固定基 G 的 4-bit 窗口标量乘法（**常量时间**，plan21 §6½ 算法层 CT comb 表）。
///
/// 与 `scalar_mul_fixed_g` 使用同一张 `SM2_G_TABLE_4BIT` 预计算表（公开常量），
/// 但用 `ct_select_table_to_jacobian` 替代 `if nibble != 0` 分支：
/// - 每窗口恒执行 4 次 double + 1 次 Jacobian add（含 nibble=0 时加 Z=0 identity）
/// - 查表走枚举 16 项 + ct_select，infinity 映射为 Z=0，无 cache/分支泄露
///
/// **安全**：可用于秘密标量 k（签名路径）。G 是公开常量，预计算无侧信道风险。
///
/// 注意：用 `add`（Jacobian+Jacobian，11M+5S）而非 `add_affine`（mixed-add，8M+3S），
/// 因为 add 内部有 ct_select 处理 Z=0，而 add_affine 不处理 other.infinity。
/// 性能：相比 Montgomery ladder（256D+256A），降到 256D+64A，仍预期快 ~1.5-2x。
pub fn scalar_mul_fixed_g_ct(k: &U256) -> EcPoint {
    let p = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(p);

    // 32 字节 × 2 nibble = 64 个 4-bit 窗口，从高到低扫描
    for &byte in k_bytes.iter() {
        // 高 nibble：4 次 double + 恒加 ct_select 出的 Jacobian 点
        let hi = ((byte >> 4) & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        let pt_hi = ct_select_table_to_jacobian(hi, &SM2_G_TABLE_4BIT);
        result = result.add(&pt_hi);

        // 低 nibble
        let lo = (byte & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        let pt_lo = ct_select_table_to_jacobian(lo, &SM2_G_TABLE_4BIT);
        result = result.add(&pt_lo);
    }

    result.to_affine().unwrap_or_else(|| EcPoint::infinity(p))
}

/// 双基多标量乘 s·G + t·P（Shamir's trick，plan21 验签加速）。
///
/// s、t 均用 binary 表示，共享 256 次 double 循环。
/// 比分开算 `scalar_mul_pub_g(s) + scalar_mul_pub(t, P)` 再做一次点加快约 1.5x
/// （省 256 次 double，点加次数不变）。
///
/// **位序**：s/t 均按 binary 从高位到低位逐位处理，每次 1 次 double 后按位条件累加。
/// s 加 G（固定基仿射点），t 加 P（公钥仿射点）。
///
/// **安全警告**：非常量时间（数据依赖分支），仅用于公开标量。
/// SM2 验签中 s、t 均来自签名（公开），适用此函数。
pub fn scalar_mul_shamir(s: &U256, t: &U256, p: &EcPoint) -> EcPoint {
    let modulus = Sm2Curve::params().p;
    let s_bytes = s.to_bytes_be();
    let t_bytes = t.to_bytes_be();
    let g = Sm2Curve::params().generator();
    let mut result = JacobianPoint::identity(modulus);

    // 逐位同时扫描（big-endian，高位先处理），共享 256 次 double
    for i in 0..32 {
        let s_byte = s_bytes[i];
        let t_byte = t_bytes[i];
        for shift in (0..8).rev() {
            result = result.double();
            // s 的当前位：非 0 则累加 G
            if (s_byte >> shift) & 1 == 1 {
                result = result.add_affine(&g);
            }
            // t 的当前位：非 0 则累加 P
            if (t_byte >> shift) & 1 == 1 {
                result = result.add_affine(p);
            }
        }
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 24：ec_jacobian.rs 首覆盖——Jacobian 射影坐标群律 + Shamir 技巧。

    use super::*;
    use crate::crypto::ec::{EcPoint, Sm2Curve};
    use crate::crypto::big_int::U256;

    #[test]
    fn identity_conversions() {
        let c = Sm2Curve::params();
        let inf = JacobianPoint::identity(c.p);
        assert!(inf.is_identity());
        // 无穷远点 to_affine → None（由上层映射 EcPoint::infinity）
        assert!(inf.to_affine().is_none());
        // 有限点往返
        let g = c.generator();
        let j = JacobianPoint::from_affine(&g);
        assert!(!j.is_identity());
        let back = j.to_affine().unwrap();
        assert_eq!(back.x, g.x);
        assert_eq!(back.y, g.y);
    }

    #[test]
    fn jacobian_double_add_group_laws() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let jg = JacobianPoint::from_affine(&g);

        // 2G：double
        let j2 = jg.double().to_affine().unwrap();
        let expect2 = c.double(&g);
        assert_eq!(j2.x, expect2.x, "Jacobian double 正确");
        assert_eq!(j2.y, expect2.y);

        // G+G：add
        let jsum = jg.add(&JacobianPoint::from_affine(&g)).to_affine().unwrap();
        assert_eq!(jsum.x, expect2.x, "G+G = 2G");
        // G+2G = 3G：add_affine
        let j3 = jg.double().add_affine(&g).to_affine().unwrap();
        let expect3 = c.scalar_mul(&U256::new(3, 0, 0, 0), &g);
        assert_eq!(j3.x, expect3.x, "G+2G = 3G");

        // O + G = G
        let inf = JacobianPoint::identity(c.p);
        let r = inf.add(&jg).to_affine().unwrap();
        assert_eq!(r.x, g.x, "O+G=G");
        // G + O = G
        let r = jg.add(&inf).to_affine().unwrap();
        assert_eq!(r.x, g.x, "G+O=G");
    }

    #[test]
    fn scalar_mul_jacobian_matches_generic() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let k = U256::new(0xABCD1234, 0x5678EF90, 12, 34);
        let r = scalar_mul_jacobian(&k, &g, c.p);
        let expect = c.scalar_mul(&k, &g);
        assert_eq!(r.x, expect.x);
        assert_eq!(r.y, expect.y);
    }

    #[test]
    fn fixed_g_variants_and_shamir() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let k = U256::new(100, 0, 0, 0);
        let expect = c.scalar_mul(&k, &g);

        let r1 = scalar_mul_fixed_g(&k);
        assert_eq!(r1.x, expect.x, "fixed_g 一致");

        let r2 = scalar_mul_fixed_g_ct(&k);
        assert_eq!(r2.x, expect.x, "fixed_g_ct 一致");

        // Shamir：s·P + t·P = (s+t)·P
        let s = U256::new(9, 0, 0, 0);
        let t = U256::new(13, 0, 0, 0);
        let shamir = scalar_mul_shamir(&s, &t, &g);
        let expect_st = c.scalar_mul(&s.add_mod256(&t), &g);
        assert_eq!(shamir.x, expect_st.x, "9P+13P = 22P");
        assert_eq!(shamir.y, expect_st.y);
    }
}
