//! SM9 G2 点运算（Twisted Curve 上的点，坐标在 Fp2 上）
//!
//! SM9 曲线嵌入度 k=12，G2 群由扭转曲线 E'(Fp2) 上的点构成。
//! 扭转曲线方程：y² = x³ + 5u，其中 u 是 Fp2 的不可约元素（u² = -2）。
//!
//! 参考标准：GM/T 0044.5-2016《SM9 标识密码算法 第5部分：参数定义》
//!
//! 实现成熟度: [Full]（Fp2 代数已对齐 GM/T 0044 标准，G2 点运算通过 on-curve 验证）

use super::super::big_int::U256;
use super::super::ec::Sm9Curve;
use super::super::field::{Fp, Fp2};

use super::g2_helpers::{fp2_sqrt, u256_from_hex};

/// G2 点（扭转曲线 E'(Fp2) 上的点）
///
/// 坐标在 Fp2 上，无穷远点用 infinity 标志表示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcPoint2 {
    pub x: Fp2,
    pub y: Fp2,
    pub infinity: bool,
}

impl EcPoint2 {
    /// 构造有限点
    pub fn new(x: Fp2, y: Fp2) -> Self {
        Self {
            x,
            y,
            infinity: false,
        }
    }

    /// 构造无穷远点
    pub fn infinity(p: U256) -> Self {
        Self {
            x: Fp2::zero(p),
            y: Fp2::zero(p),
            infinity: true,
        }
    }

    /// 是否为无穷远点
    pub fn is_infinity(&self) -> bool {
        self.infinity
    }

    /// 将 G2 有限仿射点按未压缩格式写入调用方缓冲区。
    ///
    /// 输出格式为 `0x04 || x.a || x.b || y.a || y.b`，总长 129 字节。
    /// 该顺序与内部 `Fp2(a, b)` 表示保持一致，供缓存键、测试和后续显式序列化复用。
    pub fn to_uncompressed_bytes_into(&self, out: &mut [u8; 129]) {
        out[0] = 0x04;
        out[1..33].copy_from_slice(&self.x.a.v.to_bytes_be());
        out[33..65].copy_from_slice(&self.x.b.v.to_bytes_be());
        out[65..97].copy_from_slice(&self.y.a.v.to_bytes_be());
        out[97..129].copy_from_slice(&self.y.b.v.to_bytes_be());
    }

    /// 返回 G2 未压缩点编码。
    pub fn to_uncompressed_bytes(&self) -> [u8; 129] {
        let mut out = [0u8; 129];
        self.to_uncompressed_bytes_into(&mut out);
        out
    }
}

/// SM9 扭转曲线参数 ξ = u
///
/// GM/T 0044.5-2016 §2: F_{q²}[u] = F_q[u] / (u² - α), α = -2
/// ξ = u ∈ Fp² 用于 Fp⁴ 扩张（v² = ξ = u）。
pub fn twist_xi(p: U256) -> Fp2 {
    // ξ = u = (a=0, b=1)
    Fp2::new(Fp::zero(p), Fp::one(p))
}

/// 扭转曲线参数 b' = 5u
///
/// SM9 原始曲线 b = 5，扭转曲线 E': y² = x³ + b·u = x³ + 5u。
/// 由实际 P2 标准坐标反推确认（标准未直接给 b' 表达式，但 b'=5u 是
/// 使 P2 满足曲线方程的唯一简单 Fp² 常数）。
pub fn twist_b_prime(p: U256) -> Fp2 {
    // b' = 5u = Fp2(a=0, b=5)
    Fp2::new(Fp::zero(p), Fp::new(U256::new(5, 0, 0, 0), p))
}

/// G2 点倍乘
///
/// 在扭转曲线 E'(Fp2) 上计算 2P。
/// 扭转曲线方程：y² = x³ + b'，a=0
pub fn ec2_double(p: &EcPoint2, curve: &Sm9Curve) -> EcPoint2 {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint2::infinity(curve.p);
    }

    // λ = 3x²/(2y) — 扭转曲线 a=0
    let three = Fp2::new(Fp::new(U256::new(3, 0, 0, 0), curve.p), Fp::zero(curve.p));
    let two = Fp2::new(Fp::new(U256::new(2, 0, 0, 0), curve.p), Fp::zero(curve.p));

    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);

    EcPoint2::new(x3, y3)
}

/// G2 点加法
///
/// 在扭转曲线 E'(Fp2) 上计算 P1 + P2。
pub fn ec2_add(p1: &EcPoint2, p2: &EcPoint2, curve: &Sm9Curve) -> EcPoint2 {
    if p1.is_infinity() {
        return *p2;
    }
    if p2.is_infinity() {
        return *p1;
    }

    // P1 == P2
    if p1.x == p2.x {
        if p1.y == p2.y {
            return ec2_double(p1, curve);
        }
        // P1 == -P2 → 无穷远点
        if p1.y.add(&p2.y).is_zero() {
            return EcPoint2::infinity(curve.p);
        }
    }

    // λ = (y2 - y1) / (x2 - x1)
    let dx = p2.x.sub(&p1.x);
    let dy = p2.y.sub(&p1.y);
    let lambda = dy.mul(&dx.inv());

    let x3 = lambda.sqr().sub(&p1.x).sub(&p2.x);
    let y3 = lambda.mul(&p1.x.sub(&x3)).sub(&p1.y);

    EcPoint2::new(x3, y3)
}

/// G2 标量乘法（Montgomery ladder）
///
/// 在扭转曲线 E'(Fp2) 上计算 k*P。
pub fn ec2_scalar_mul(k: &U256, p: &EcPoint2, curve: &Sm9Curve) -> EcPoint2 {
    // 标准 double-and-add（与 G1 scalar_mul_ec 一致）
    // 之前使用 Montgomery ladder 但不变式维护有误，导致结果不在曲线上。
    let mut result = EcPoint2::infinity(curve.p);
    let mut base = *p;

    for i in 0..256 {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        if (k.words[word_idx] >> bit_idx) & 1 == 1 {
            result = ec2_add(&result, &base, curve);
        }
        base = ec2_double(&base, curve);
    }

    result
}

/// G2 生成元（SM9 标准参数）
///
/// 来源：GM/T 0044.5-2016 附录 A
/// 标准字节序遵循"左高右低"约定：Fp² 元素 (H, L) 表示 L + H·u
/// （左 H 为高维 u 系数，右 L 为低维 1 系数）。
///
/// P2.x = (0x85AEF3D078640C98597B6027B441A01FF1DD2C190F5E93C454806C11D8806141 [H],
///          0x3722755292130B08D2AAB97FD34EC120EE265948D19C17ABF9B7213BAF82D65B [L])
/// P2.y = (0x17509B092E845C1266BA0D262CBEE6ED0736A96FA347C8BD856DC76B84EBEB96 [H],
///          0xA7CF28D519BE3DA65F3170153D278FF247EFBA98A71A08116215BBA5C999A7C7 [L])
pub fn g2_generator(curve: &Sm9Curve) -> EcPoint2 {
    let p = curve.p;

    // 标准 (H, L) → Fp2(a=L, b=H)
    let gx_high = u256_from_hex("85AEF3D078640C98597B6027B441A01FF1DD2C190F5E93C454806C11D8806141");
    let gx_low = u256_from_hex("3722755292130B08D2AAB97FD34EC120EE265948D19C17ABF9B7213BAF82D65B");

    let gy_high = u256_from_hex("17509B092E845C1266BA0D262CBEE6ED0736A96FA347C8BD856DC76B84EBEB96");
    let gy_low = u256_from_hex("A7CF28D519BE3DA65F3170153D278FF247EFBA98A71A08116215BBA5C999A7C7");

    EcPoint2::new(
        Fp2::new(Fp::new(gx_low, p), Fp::new(gx_high, p)),
        Fp2::new(Fp::new(gy_low, p), Fp::new(gy_high, p)),
    )
}

/// 检查 G2 点是否在扭转曲线上
///
/// 验证 y² == x³ + b'
pub fn ec2_is_on_curve(point: &EcPoint2, curve: &Sm9Curve) -> bool {
    if point.is_infinity() {
        return true;
    }

    let b_prime = twist_b_prime(curve.p);
    let y2 = point.y.sqr();
    let x3_b = point.x.sqr().mul(&point.x).add(&b_prime);

    y2 == x3_b
}

/// 哈希到 G2 点（SM9 标准 hash-to-curve）的未完成内部实现。
///
/// 使用 try-and-increment 方法将任意长度字节映射到 G2 点。
/// 参考：GM/T 0044-2016 第 5.4.3 节。
///
/// 本函数仅验证点在扭转曲线 E'(Fp2) 上，但未乘 G2 余因子 h2，不能作为
/// 公开密码学 API 使用。保留为 crate 内部实现草稿，直到补齐 cofactor 清除。
#[allow(dead_code)]
pub(crate) fn hash_to_g2(msg: &[u8], curve: &Sm9Curve) -> EcPoint2 {
    use super::super::sm3::Sm3Hash;

    let p = curve.p;
    let mut counter = 0u32;

    loop {
        // 构造哈希输入：msg || counter
        let mut input = msg.to_vec();
        input.extend_from_slice(&counter.to_be_bytes());

        let hash = Sm3Hash::hash(&input);

        // 从哈希生成 Fp2 元素作为 x 坐标
        // 使用前 32 字节作为 x.a，后 32 字节作为 x.b
        let xa = U256::from_bytes_be(&hash[..32]).unwrap_or(U256::ZERO);
        // SM3 输出固定 32 字节，无法直接取 [32..64]；通过再次哈希得到 x.b
        let hash2 = Sm3Hash::hash(&hash);
        let xb = U256::from_bytes_be(&hash2[..32]).unwrap_or(U256::ZERO);

        let x = Fp2::new(Fp::new(xa, p), Fp::new(xb, p));

        // 计算 y² = x³ + b'
        let b_prime = twist_b_prime(p);
        let y2 = x.sqr().mul(&x).add(&b_prime);

        // 尝试求平方根（Tonelli-Shanks 或直接尝试）
        if let Some(y) = fp2_sqrt(&y2, curve) {
            // 确保 y 的第一分量为偶数（规范化）
            let y = if y.a.v.is_odd() { y.neg() } else { y };

            let point = EcPoint2::new(x, y);

            // 验证点在曲线上
            if ec2_is_on_curve(&point, curve) {
                // TODO(A-57): 此处应当乘以 G2 余因子 h2 = (p^4 - p^2 + 1) / n
                // 将点投影到 G2 子群中。h2 是 ~256 位大数，需要先实现 h2 的常量
                // 与 ec2_scalar_mul 的兼容。未修复前不可接入任何密码学操作。
                return point;
            }
        }

        counter += 1;
        if counter > 1000 {
            // 安全阀：避免无限循环
            return EcPoint2::infinity(curve.p);
        }
    }
}
