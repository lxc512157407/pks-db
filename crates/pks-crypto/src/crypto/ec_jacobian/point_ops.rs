//! 雅可比点运算（自 ec_jacobian.rs 1:1 下沉）：JacobianPoint 结构与基本运算。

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

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::ec_ct::{ct_select_jacobian, ct_select_table_to_jacobian, z_is_zero_mask};
use super::super::field::Fp;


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
