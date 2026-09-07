//! 椭圆曲线射影坐标运算（S14.2）。
//!
//! 本模块保留 RCB 接口边界，但当前执行正确性优先的仿射 fallback。
//! 第一轮复验发现原 RCB Algorithm 4/6 转录结果不在 SM2 曲线上，不能作为生产路径。
//! 后续若恢复完备公式，必须先通过独立仿射参考实现的 golden test。
//!
//! ⚠️ **仅限 SM2 曲线**（🟠-2 审计批次 04）：本模块的 `affine_double` 硬编码
//! `a = -3`（SM2 曲线参数 a = p-3），仅适用于 SM2（GB/T 32918.5-2017）。
//! SM9 曲线 a=0，若复用本模块会产生错误结果。当前唯一生产调用方是
//! `ec.rs::Sm2Curve::scalar_mul`（line 237）和 `Sm2Curve::add`（line 194-195），
//! SM9 走独立的 `sm9/pairing/` 模块，不经此路径。

// 密码学核心模块：循环边界恒定（0..4 等），文件级豁免
#![allow(clippy::indexing_slicing)]
use super::big_int::U256;
use super::ec::{EcPoint, ec_add_affine};
use super::field::Fp;

/// 射影坐标点 (X:Y:Z)，无穷远点为 (0:1:0)。
///
/// 与仿射坐标的对应关系：(x,y) = (X/Z, Y/Z)。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectivePoint {
    pub x: Fp,
    pub y: Fp,
    pub z: Fp,
}

/// 构造 1 的 Fp 值（用于 identity 点的 Y 分量）。
fn fp_one(modulus: U256) -> Fp {
    Fp::new(U256::new(1, 0, 0, 0), modulus)
}

/// 仿射坐标倍点（SM2 专用）。
///
/// 🟠-2（审计批次 04）：倍点公式 `λ = (3x² + a) / 2y` 中的曲线参数 `a` 硬编码为
/// `-3`（`p - 3`），这是 SM2 曲线的参数（a = -3）。SM9 曲线 a=0，不能复用此函数。
///
/// `_b` 参数当前未使用（原 RCB 完备公式需要 b，仿射 fallback 不需要），
/// 保留签名以维持调用方 `ec_add_affine` 的闭包接口稳定。
fn affine_double(point: &EcPoint, _b: Fp) -> EcPoint {
    if point.is_infinity() || point.y.is_zero() {
        return EcPoint::infinity(point.x.p);
    }

    let three_raw = U256::new(3, 0, 0, 0);
    let three = Fp::new(three_raw, point.x.p);
    let two = Fp::new(U256::new(2, 0, 0, 0), point.x.p);
    let a = Fp::new(point.x.p.sub_mod256(&three_raw), point.x.p);
    let lambda = point
        .x
        .sqr()
        .mul(&three)
        .add(&a)
        .mul(&two.mul(&point.y).inv());
    let x3 = lambda.sqr().sub(&point.x).sub(&point.x);
    let y3 = lambda.mul(&point.x.sub(&x3)).sub(&point.y);

    EcPoint::new(x3, y3)
}

impl ProjectivePoint {
    /// 从仿射点构造射影点（Z=1）；仿射无穷远点映射为射影无穷远点。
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

    /// 无穷远点 (0:1:0)。
    pub fn identity(modulus: U256) -> Self {
        Self {
            x: Fp::zero(modulus),
            y: fp_one(modulus),
            z: Fp::zero(modulus),
        }
    }

    /// 判断是否为无穷远点（Z=0）。非常量时间，仅供调试/测试使用。
    pub fn is_identity(&self) -> bool {
        self.z.is_zero()
    }

    /// 转换回仿射坐标。无穷远点（Z=0）返回 None。
    pub fn to_affine(&self) -> Option<EcPoint> {
        if self.z.is_zero() {
            return None;
        }
        let z_inv = self.z.inv();
        Some(EcPoint::new(self.x.mul(&z_inv), self.y.mul(&z_inv)))
    }

    /// 点加法 fallback：先转仿射坐标，使用已通过 KAT 的仿射公式。
    pub fn add_rcb(&self, other: &Self, b: &Fp) -> Self {
        let modulus = self.x.p;
        let p1 = self
            .to_affine()
            .unwrap_or_else(|| EcPoint::infinity(modulus));
        let p2 = other
            .to_affine()
            .unwrap_or_else(|| EcPoint::infinity(modulus));
        let sum = ec_add_affine(&p1, &p2, |point| affine_double(point, *b));
        Self::from_affine(&sum)
    }

    /// 倍点 fallback：使用仿射公式保证结果仍在曲线上。
    pub fn double_rcb(&self, b: &Fp) -> Self {
        let modulus = self.x.p;
        let point = self
            .to_affine()
            .unwrap_or_else(|| EcPoint::infinity(modulus));
        let doubled = affine_double(&point, *b);
        Self::from_affine(&doubled)
    }

    /// 取负：(X:Y:Z) → (X:-Y:Z)。
    pub fn neg(&self) -> Self {
        Self {
            x: self.x,
            y: self.y.neg(),
            z: self.z,
        }
    }
}

/// 射影坐标点的无分支条件交换。
///
/// 当 mask 为全 1（0xFFFF...FFFF）时交换 a 和 b，mask 为全 0 时不交换。
/// 对每个 U256 word 执行 XOR-mask 技术，无分支、无时序差异。
pub fn cswap_proj(a: &mut ProjectivePoint, b: &mut ProjectivePoint, mask: u64) {
    for w in 0..4 {
        let swap_x = (a.x.v.words[w] ^ b.x.v.words[w]) & mask;
        a.x.v.words[w] ^= swap_x;
        b.x.v.words[w] ^= swap_x;
        let swap_y = (a.y.v.words[w] ^ b.y.v.words[w]) & mask;
        a.y.v.words[w] ^= swap_y;
        b.y.v.words[w] ^= swap_y;
        let swap_z = (a.z.v.words[w] ^ b.z.v.words[w]) & mask;
        a.z.v.words[w] ^= swap_z;
        b.z.v.words[w] ^= swap_z;
    }
}

/// 标量乘法 fallback：使用仿射 double-and-add 保证正确性。
///
/// 原 RCB ladder 在复验中产生不在曲线上的点；当前生产路径先回到已验证的仿射公式。
pub fn scalar_mul_rcb(k: &U256, p: &EcPoint, modulus: U256, b: U256) -> EcPoint {
    let b_fp = Fp::new(b, modulus);
    let mut result = EcPoint::infinity(modulus);
    let mut addend = *p;

    for i in 0..256 {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        if ((k.words[word_idx] >> bit_idx) & 1) == 1 {
            result = ec_add_affine(&result, &addend, |point| affine_double(point, b_fp));
        }
        addend = affine_double(&addend, b_fp);
    }

    result
}
