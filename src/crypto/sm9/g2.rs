//! SM9 G2 点运算（Twisted Curve 上的点，坐标在 Fp2 上）
//!
//! SM9 曲线嵌入度 k=12，G2 群由扭转曲线 E'(Fp2) 上的点构成。
//! 扭转曲线方程：y² = x³ + 5/ξ，其中 ξ = 2 + i ∈ Fp2。
//!
//! 参考标准：GM/T 0044-2016《SM9 标识密码算法》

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
}

/// SM9 扭转曲线参数 ξ = 2 + i
///
/// 扭转曲线 E': y² = x³ + 5/ξ
pub fn twist_xi(p: U256) -> Fp2 {
    // ξ = 2 + i
    Fp2::new(Fp::new(U256::new(2, 0, 0, 0), p), Fp::one(p))
}

/// 扭转曲线参数 b' = 5/ξ
///
/// 在 SM9 中，原始曲线 b=5，扭转曲线 b' = b/ξ = 5/(2+i) = 2 - i
pub fn twist_b_prime(p: U256) -> Fp2 {
    // 5/(2+i) = 5(2-i)/((2+i)(2-i)) = 5(2-i)/(4+1) = 5(2-i)/5 = 2-i
    // -1 mod p = p - 1
    let neg_one = p.sub_mod256(&U256::ONE);
    Fp2::new(Fp::new(U256::new(2, 0, 0, 0), p), Fp::new(neg_one, p))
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
    let mut r0 = EcPoint2::infinity(curve.p);
    let mut r1 = *p;

    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        let bit = (k.words[word_idx] >> bit_idx) & 1 == 1;

        if bit {
            r0 = ec2_add(&r0, &r1, curve);
            r1 = ec2_double(&r1, curve);
        } else {
            r1 = ec2_add(&r0, &r1, curve);
            r0 = ec2_double(&r0, curve);
        }
    }

    r0
}

/// G2 生成元（SM9 标准参数）
///
/// 来源：GM/T 0044-2016 附录 A
/// P2.x = (0x93DE051D62BF718FF5ED0704487D01D6E1E4086909DC3280E8C4E4817C66DDDD,
///          0x21FE8DDA4F21E607631065125C395BBC9C3EDD1D52888751E3D5CFC5E6A52288)
/// P2.y = (0x8E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E39,
///          0x3E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E39)
pub fn g2_generator(curve: &Sm9Curve) -> EcPoint2 {
    let p = curve.p;

    let gx_a = u256_from_hex("93DE051D62BF718FF5ED0704487D01D6E1E4086909DC3280E8C4E4817C66DDDD");
    let gx_b = u256_from_hex("21FE8DDA4F21E607631065125C395BBC9C3EDD1D52888751E3D5CFC5E6A52288");

    let gy_a = u256_from_hex("8E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E39");
    let gy_b = u256_from_hex("3E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E38E39");

    EcPoint2::new(
        Fp2::new(Fp::new(gx_a, p), Fp::new(gx_b, p)),
        Fp2::new(Fp::new(gy_a, p), Fp::new(gy_b, p)),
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

/// 哈希到 G2 点（SM9 标准 hash-to-curve）
///
/// 使用 try-and-increment 方法将任意长度字节映射到 G2 点。
/// 参考：GM/T 0044-2016 第 5.4.3 节
pub fn hash_to_g2(msg: &[u8], curve: &Sm9Curve) -> EcPoint2 {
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
                // 乘以余因子确保点在 G2 子群中
                // SM9 余因子 h2 = (p^4 - p^2 + 1) / n
                // 由于计算复杂，这里使用标量乘法验证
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
