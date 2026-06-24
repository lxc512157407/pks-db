//! G2 Jacobian 射影坐标 + 线函数计算（R-ate Miller loop 核心）
//!
//! SM9 G2 曲线 y² = x³ + 5u（a=0），在 Jacobian 坐标 (X:Y:Z) 下，
//! 仿射 (x,y) 对应 (X:Y:Z) = (x:y:1)。倍乘和加法返回线函数 ℓ 的
//! 稀疏系数（LineEval），供 Miller loop 直接乘入累积值 f。
//!
//! 线函数槽位约定见 `field::fp12::LineEval`。

use super::super::super::ec::EcPoint;
use super::super::super::field::{Fp, Fp2, LineEval};
use super::super::g2::EcPoint2;

/// G1 Jacobian 射影坐标点 (X:Y:Z)，仿射坐标为 x=X/Z², y=Y/Z³。
///
/// 为什么先放在 pairing::jacobian：当前主要服务 SM9 的 P1 fixed-base 路径，
/// 目标是把 64 次窗口累加中的仿射 inversion 推迟到最后一次归一化。
#[derive(Clone, Copy, Debug)]
pub struct G1Jacobian {
    pub x: Fp,
    pub y: Fp,
    pub z: Fp,
}

impl G1Jacobian {
    pub fn identity(p: super::super::super::big_int::U256) -> Self {
        Self {
            x: Fp::zero(p),
            y: Fp::one(p),
            z: Fp::zero(p),
        }
    }

    pub fn from_affine(p: &EcPoint) -> Self {
        if p.is_infinity() {
            return Self::identity(p.x.p);
        }
        Self {
            x: p.x,
            y: p.y,
            z: Fp::one(p.x.p),
        }
    }

    pub fn is_infinity(&self) -> bool {
        self.z.is_zero()
    }

    pub fn to_affine(&self) -> EcPoint {
        if self.is_infinity() {
            return EcPoint::infinity(self.x.p);
        }
        let z_inv = self.z.inv();
        let z2_inv = z_inv.sqr();
        let z3_inv = z2_inv.mul(&z_inv);
        EcPoint::new(self.x.mul(&z2_inv), self.y.mul(&z3_inv))
    }

    /// a=0 曲线的 Jacobian 倍点公式。SM9 G1 为 y²=x³+5，所以可省去 aZ⁴ 项。
    pub fn double(&self) -> Self {
        if self.is_infinity() || self.y.is_zero() {
            return Self::identity(self.x.p);
        }

        let xx = self.x.sqr();
        let yy = self.y.sqr();
        let yyyy = yy.sqr();
        let t = self.x.add(&yy).sqr().sub(&xx).sub(&yyyy);
        let s = t.add(&t);
        let m = xx.add(&xx).add(&xx);
        let x3 = m.sqr().sub(&s.add(&s));
        let two_yyyy = yyyy.add(&yyyy);
        let four_yyyy = two_yyyy.add(&two_yyyy);
        let eight_yyyy = four_yyyy.add(&four_yyyy);
        let y3 = m.mul(&s.sub(&x3)).sub(&eight_yyyy);
        let yz = self.y.mul(&self.z);
        let z3 = yz.add(&yz);

        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    /// Jacobian + affine mixed add。常规路径假设 q 来自 fixed-base 表。
    pub fn add_affine(&self, q: &EcPoint) -> Self {
        if q.is_infinity() {
            return *self;
        }
        if self.is_infinity() {
            return Self::from_affine(q);
        }

        let z1z1 = self.z.sqr();
        let u2 = q.x.mul(&z1z1);
        let s2 = q.y.mul(&self.z.mul(&z1z1));
        let h = u2.sub(&self.x);
        let r = s2.sub(&self.y);

        if h.is_zero() {
            if r.is_zero() {
                return self.double();
            }
            return Self::identity(self.x.p);
        }

        let hh = h.sqr();
        let hhh = h.mul(&hh);
        let v = self.x.mul(&hh);
        let x3 = r.sqr().sub(&hhh).sub(&v.add(&v));
        let y3 = r.mul(&v.sub(&x3)).sub(&self.y.mul(&hhh));
        let z3 = self.z.mul(&h);

        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }
}

/// G2 Jacobian 射影坐标点 (X:Y:Z)，Z=0 表示无穷远点
#[derive(Clone, Copy, Debug)]
pub struct G2Jacobian {
    pub x: Fp2,
    pub y: Fp2,
    pub z: Fp2,
}

impl G2Jacobian {
    /// 从仿射点构造（Z=1）
    pub fn from_affine(q: &EcPoint2) -> Self {
        // 无穷远点用 Z=0 表示，XY 任取非零避免后续除零
        if q.is_infinity() {
            let p = q.x.a.p;
            return Self {
                x: Fp2::one(p),
                y: Fp2::one(p),
                z: Fp2::zero(p),
            };
        }
        Self {
            x: q.x,
            y: q.y,
            z: Fp2::one(q.x.a.p),
        }
    }

    /// 是否为无穷远点（Z=0）
    ///
    /// Reason: 当前 R-ate Miller loop 保证输入为非零 G2 生成元，主循环不触发无穷远检查；
    /// 但作为 Jacobian 点的完备 API 保留，供未来签名验证（需判子群）/测试断言使用。
    #[allow(dead_code)]
    pub fn is_infinity(&self) -> bool {
        self.z.is_zero()
    }

    pub fn to_affine(&self) -> EcPoint2 {
        if self.is_infinity() {
            return EcPoint2::infinity(self.x.a.p);
        }
        let z_inv = self.z.inv();
        let z2_inv = z_inv.sqr();
        let z3_inv = z2_inv.mul(&z_inv);
        EcPoint2::new(self.x.mul(&z2_inv), self.y.mul(&z3_inv))
    }

    /// 纯点倍：复用已验证的 Miller Jacobian 倍点公式，只丢弃线函数。
    pub fn double(&self) -> Self {
        self.double_with_line().0
    }

    /// Jacobian + affine mixed add：仅返回点，不生成 Miller line。
    ///
    /// 这个函数用于 P2 fixed-base 的运行时累加。它不参与 Miller loop，因此不需要
    /// 线函数系数；正常路径避免仿射 add 的 Fp2 inversion，只在最终 `to_affine` 时归一化。
    pub fn add_affine(&self, q: &EcPoint2) -> Self {
        if q.is_infinity() {
            return *self;
        }
        if self.is_infinity() {
            return Self::from_affine(q);
        }

        let (x1, y1, z1) = (&self.x, &self.y, &self.z);
        let z1sq = z1.sqr();
        let u2 = q.x.mul(&z1sq);
        let s2 = q.y.mul(&z1.mul(&z1sq));
        let h = u2.sub(x1);
        let r = s2.sub(y1);

        if h.is_zero() {
            if r.is_zero() {
                return self.double();
            }
            return Self {
                x: Fp2::one(self.x.a.p),
                y: Fp2::one(self.x.a.p),
                z: Fp2::zero(self.x.a.p),
            };
        }

        let h2 = h.sqr();
        let h3 = h.mul(&h2);
        let x1h2 = x1.mul(&h2);
        let x3 = r.sqr().sub(&h3).sub(&x1h2.add(&x1h2));
        let y3 = r.mul(&x1h2.sub(&x3)).sub(&y1.mul(&h3));
        let z3 = h.mul(z1);

        Self {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    /// 点倍 + 切线线函数（SM9 G2 曲线 a=0 专用公式）
    ///
    /// 返回 (2T, ℓ_{T,T})，线函数系数按 LineEval 三槽位约定。
    ///
    /// 推导（D-type twist BN256，对照 sm9_core/libsmx）：
    ///   - 切线斜率隐含在 E = 3X₁² 中（a=0 曲线 λ = 3x²/2y）
    ///   - a 槽 = 2Y₁Z₁³·u：切线方程的 yP 系数（×yP → 1 槽）
    ///   - b 槽 = 3X₁³ - 2Y₁²：切线方程常数项（→ v·w 槽）
    ///   - c 槽 = -3X₁²Z₁²：切线方程的 xP 系数（×xP → v²·w 槽）
    pub fn double_with_line(&self) -> (Self, LineEval) {
        let (x1, y1, z1) = (&self.x, &self.y, &self.z);

        // — Jacobian 点倍公式（dbl-2009-l，a=0）—
        let b = y1.sqr(); // B = Y₁²
        let c = b.sqr(); // C = B² = Y₁⁴
        let tmp = x1.add(&b).sqr().sub(&x1.sqr()).sub(&c); // (X₁+B)² - X₁² - C
        let d = tmp.add(&tmp); // D = 2·((X₁+B)²-A-C) = 4·X₁·Y₁²
        let e = x1.sqr().add(&x1.sqr()).add(&x1.sqr()); // E = 3·X₁²
        let x3 = e.sqr().sub(&d.add(&d)); // X₃ = E² - 2D
        let z3 = y1.mul(z1).add(&y1.mul(z1)); // Z₃ = 2·Y₁·Z₁
        let c2 = c.add(&c);
        let c4 = c2.add(&c2);
        let eight_c = c4.add(&c4); // 8·C = 8·Y₁⁴
        let y3 = e.mul(&d.sub(&x3)).sub(&eight_c); // Y₃ = E·(D-X₃) - 8C

        // — 线函数系数 —
        let z1sq = z1.sqr();
        let line = LineEval {
            a: z3.mul(&z1sq).mul_by_i(),   // 2Y₁Z₁·Z₁²·u = 2Y₁Z₁³·u
            b: x1.mul(&e).sub(&b.add(&b)), // X₁·E - 2B = 3X₁³ - 2Y₁²
            c: e.mul(&z1sq).neg(),         // -E·Z₁² = -3X₁²Z₁²
        };

        (
            Self {
                x: x3,
                y: y3,
                z: z3,
            },
            line,
        )
    }

    /// 混合点加（self: Jacobian + q: 仿射）+ 割线线函数
    ///
    /// 返回 (T+Q, ℓ_{T,Q})，利用 q.z=1 优化（省去 Z₂ 相关乘法）。
    ///
    /// 线函数推导：
    ///   - a 槽 = H·Z₁·u：割线方程的 yP 系数（H = X₂Z₁²-X₁）
    ///   - b 槽 = X₁Y₂Z₁ - X₂Y₁：割线方程常数项
    ///   - c 槽 = -(Y₂Z₁³-Y₁) = -R：割线方程的 xP 系数
    pub fn add_with_line(&self, q: &EcPoint2) -> (Self, LineEval) {
        let (x1, y1, z1) = (&self.x, &self.y, &self.z);
        let (x2, y2) = (&q.x, &q.y);

        // — 混合 Jacobian-Affine 加法 —
        let z1sq = z1.sqr();
        let u2 = x2.mul(&z1sq); // U₂ = X₂·Z₁²
        let s2 = y2.mul(&z1.mul(&z1sq)); // S₂ = Y₂·Z₁³
        let h = u2.sub(x1); // H = U₂ - X₁
        let r = s2.sub(y1); // R = S₂ - Y₁
        let h2 = h.sqr();
        let h3 = h.mul(&h2);
        let x1h2 = x1.mul(&h2);
        let x3 = r.sqr().sub(&h3).sub(&x1h2.add(&x1h2)); // R² - H³ - 2·X₁H²
        let y3 = r.mul(&x1h2.sub(&x3)).sub(&y1.mul(&h3)); // R·(X₁H²-X₃) - Y₁H³
        let z3 = h.mul(z1); // Z₃ = H·Z₁（因 Z₂=1）

        // — 线函数系数 —
        let line = LineEval {
            a: z3.mul_by_i(),                       // H·Z₁·u
            b: x1.mul(z1).mul(y2).sub(&x2.mul(y1)), // X₁·Y₂·Z₁ - X₂·Y₁
            c: r.neg(),                             // -R
        };

        (
            Self {
                x: x3,
                y: y3,
                z: z3,
            },
            line,
        )
    }
}
