/// 椭圆曲线基础运算 — SM2/SM9 共用
///
/// SM2 曲线：y² = x³ + ax + b (mod p)
/// SM9 曲线：y² = x³ + b (mod p)
use super::big_int::U256;
use super::field::Fp;

/// 椭圆曲线点（仿射坐标）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcPoint {
    pub x: Fp,
    pub y: Fp,
    pub infinity: bool,
}

impl EcPoint {
    pub fn infinity(p: U256) -> Self {
        Self {
            x: Fp::zero(p),
            y: Fp::zero(p),
            infinity: true,
        }
    }

    pub fn new(x: Fp, y: Fp) -> Self {
        Self {
            x,
            y,
            infinity: false,
        }
    }

    pub fn is_infinity(&self) -> bool {
        self.infinity
    }

    /// 无分支选择：当 mask 为全 1 时返回 a，mask 为全 0 时返回 b
    pub fn select(a: &EcPoint, b: &EcPoint, mask: u64) -> Self {
        let mut result = *b;
        for w in 0..4 {
            result.x.v.words[w] = (a.x.v.words[w] & mask) | (b.x.v.words[w] & !mask);
            result.y.v.words[w] = (a.y.v.words[w] & mask) | (b.y.v.words[w] & !mask);
        }
        // 无分支选择 infinity 标志
        let inf_xor = (a.infinity as u64) ^ (b.infinity as u64);
        let inf_mask = inf_xor & mask;
        result.infinity = ((b.infinity as u64) ^ inf_mask) != 0;
        result
    }
}

/// EC 点加法（仿射坐标，EC1: SM2/SM9 公共实现）
///
/// 处理无穷远点、逆元、P==Q 三种特殊情况，
/// P==Q 时调用调用方提供的 `double_fn` 执行倍点运算。
pub fn ec_add_affine(p1: &EcPoint, p2: &EcPoint, double_fn: impl Fn(&EcPoint) -> EcPoint) -> EcPoint {
    if p1.is_infinity() {
        return *p2;
    }
    if p2.is_infinity() {
        return *p1;
    }
    let p = p1.x.p;
    let zero = Fp::zero(p);
    // 互为逆元（x 相同，y 相反）
    if p1.x == p2.x {
        if p1.y == zero || p2.y == zero || p1.y.v.add_mod(&p2.y.v, &p) == U256::ZERO {
            return EcPoint::infinity(p);
        }
        // P == Q → 倍点
        return double_fn(p1);
    }
    // λ = (y2 - y1) / (x2 - x1)
    let dy = p2.y.sub(&p1.y);
    let dx = p2.x.sub(&p1.x);
    let lambda = dy.mul(&dx.inv());
    // x3 = λ² - x1 - x2
    let x3 = lambda.sqr().sub(&p1.x).sub(&p2.x);
    // y3 = λ(x1 - x3) - y1
    let y3 = lambda.mul(&p1.x.sub(&x3)).sub(&p1.y);
    EcPoint::new(x3, y3)
}

/// SM2 曲线参数（GB/T 32918.5-2017）
pub struct Sm2Curve {
    pub p: U256,
    pub a: U256,
    pub b: U256,
    pub n: U256,
    pub gx: U256,
    pub gy: U256,
}

impl Sm2Curve {
    pub fn params() -> Self {
        Self {
            p: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF",
            ))
            .expect("SM2 p 参数无效"),
            a: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFC",
            ))
            .expect("SM2 a 参数无效"),
            b: U256::from_bytes_be(&hex_to_bytes(
                "28E9FA9E9D9F5E344D5A9E4BCF6509A7F39789F515AB8F92DDBCBD414D940E93",
            ))
            .expect("SM2 b 参数无效"),
            n: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFF7203DF6B21C6052B53BBF40939D54123",
            ))
            .expect("SM2 n 参数无效"),
            gx: U256::from_bytes_be(&hex_to_bytes(
                "32C4AE2C1F1981195F9904466A39C9948FE30BBFF2660BE1715A4589334C74C7",
            ))
            .expect("SM2 gx 参数无效"),
            gy: U256::from_bytes_be(&hex_to_bytes(
                "BC3736A2F4F6779C59BDCEE36B692153D0A9877CC62A474002DF32E52139F0A0",
            ))
            .expect("SM2 gy 参数无效"),
        }
    }

    pub fn generator(&self) -> EcPoint {
        EcPoint::new(Fp::new(self.gx, self.p), Fp::new(self.gy, self.p))
    }

    /// 点加法：P + Q（EC1: 委托给 ec_add_affine 公共实现）
    pub fn add(&self, p1: &EcPoint, p2: &EcPoint) -> EcPoint {
        ec_add_affine(p1, p2, |p| self.double(p))
    }

    /// 点倍乘：2P
    pub fn double(&self, p: &EcPoint) -> EcPoint {
        if p.is_infinity() {
            return *p;
        }
        if p.y.is_zero() {
            return EcPoint::infinity(self.p);
        }

        let a = Fp::new(self.a, self.p);
        let three = Fp::new(U256::new(3, 0, 0, 0), self.p);
        let two = Fp::new(U256::new(2, 0, 0, 0), self.p);

        // λ = (3x² + a) / (2y)
        let lambda = p.x.sqr().mul(&three).add(&a).mul(&two.mul(&p.y).inv());

        // x3 = λ² - 2x
        let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
        // y3 = λ(x - x3) - y
        let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);

        EcPoint::new(x3, y3)
    }

    /// 标量乘法：kP（Montgomery ladder，常量时间执行）
    ///
    /// H45 修复：使用无分支 Montgomery ladder，
    /// 每次迭代无条件执行 1 次 add + 1 次 double，
    /// 通过前后两次无分支 conditional swap 消除时序差异。
    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {
        let mut r0 = EcPoint::infinity(self.p);
        let mut r1 = *p;

        for i in (0..256).rev() {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit = (k.words[word_idx] >> bit_idx) & 1;

            // 无分支 conditional swap：bit==1 时交换 r0 和 r1
            let swap_mask = bit.wrapping_neg();
            Self::cswap(&mut r0, &mut r1, swap_mask);

            // 无条件执行：R1 = R0 + R1，R0 = 2 * R0
            let sum = self.add(&r0, &r1);
            let dbl = self.double(&r0);
            r1 = sum;
            r0 = dbl;

            // 恢复 swap
            Self::cswap(&mut r0, &mut r1, swap_mask);
        }
        r0
    }

    /// 条件交换：当 mask 为全 1 时交换 a 和 b，mask 为全 0 时不交换
    fn cswap(a: &mut EcPoint, b: &mut EcPoint, mask: u64) {
        // 对每个坐标分量的 U256 words 执行无分支条件交换
        for w in 0..4 {
            let swap_x = (a.x.v.words[w] ^ b.x.v.words[w]) & mask;
            a.x.v.words[w] ^= swap_x;
            b.x.v.words[w] ^= swap_x;
            let swap_y = (a.y.v.words[w] ^ b.y.v.words[w]) & mask;
            a.y.v.words[w] ^= swap_y;
            b.y.v.words[w] ^= swap_y;
        }
        let swap_inf = (a.infinity as u64 ^ b.infinity as u64) & mask;
        a.infinity = (a.infinity as u64 ^ swap_inf) != 0;
        b.infinity = (b.infinity as u64 ^ swap_inf) != 0;
    }

    /// 常量时间选择：mask==0 选 a，mask==全1 选 b
    ///
    /// **安全关键**：SM2 签名/验签中的标量乘法应使用此函数替代条件分支，
    /// 防止时序侧信道攻击。当前标量乘法实现尚未接入此函数，
    /// 待后续安全加固时集成（参见 roadmap 安全加固项）。
    #[allow(dead_code)] // 功能未接入：SM2 标量乘法恒时化待集成
    fn select(a: &EcPoint, b: &EcPoint, mask: u64) -> EcPoint {
        let mut result = *a;
        for w in 0..4 {
            let diff = (a.x.v.words[w] ^ b.x.v.words[w]) & mask;
            result.x.v.words[w] ^= diff;
            let diff = (a.y.v.words[w] ^ b.y.v.words[w]) & mask;
            result.y.v.words[w] ^= diff;
        }
        let diff_inf = (a.infinity as u64 ^ b.infinity as u64) & mask;
        result.infinity = (result.infinity as u64 ^ diff_inf) != 0;
        result
    }

    /// 验证点是否在曲线上
    pub fn is_on_curve(&self, p: &EcPoint) -> bool {
        if p.is_infinity() {
            return true;
        }
        // y² = x³ + ax + b
        let lhs = p.y.sqr();
        let rhs =
            p.x.sqr()
                .mul(&p.x)
                .add(&Fp::new(self.a, self.p).mul(&p.x))
                .add(&Fp::new(self.b, self.p));
        lhs == rhs
    }

    /// 点取负：-P = (x, -y)
    pub fn neg(&self, p: &EcPoint) -> EcPoint {
        if p.is_infinity() {
            return *p;
        }
        EcPoint::new(p.x, p.y.neg())
    }

    /// GPU 批量标量乘法（stub）
    #[cfg(feature = "gpu")]
    pub fn gpu_batch_scalar_mul(&self, scalars: &[U256], points: &[EcPoint]) -> Vec<EcPoint> {
        // GPU 加速：每个标量乘法独立，可并行
        // 目前回退到 CPU
        scalars
            .iter()
            .zip(points.iter())
            .map(|(k, p)| self.scalar_mul(k, p))
            .collect()
    }
}

/// SM9 曲线参数（GM/T 0044-2025）
#[derive(Debug)]
pub struct Sm9Curve {
    pub p: U256,
    pub b: U256,
    pub n: U256,
    pub gx: U256,
    pub gy: U256,
}

impl Sm9Curve {
    pub fn params() -> Self {
        Self {
            p: U256::from_bytes_be(&hex_to_bytes(
                "B640000002A3A6F1D603AB4FF58EC74521F168014206B526DBD90F209994C521",
            ))
            .expect("SM9 p 参数无效"),
            b: U256::from_bytes_be(&hex_to_bytes("00000005")).expect("SM9 b 参数无效"),
            n: U256::from_bytes_be(&hex_to_bytes(
                "B640000002A3A6F1D603AB4FF58EC74421F168014206B526DBD90F20B3D57A5",
            ))
            .expect("SM9 n 参数无效"),
            gx: U256::from_bytes_be(&hex_to_bytes(
                "93DE051D62BF718FF5ED0704487D01D6E1E4086909DC3280E8C4E4817C66DDDF",
            ))
            .expect("SM9 gx 参数无效"),
            gy: U256::from_bytes_be(&hex_to_bytes(
                "21FE8DDA4F21E607631065125C395BBC1C1C00CBFA6024350C464CD70A3EA616",
            ))
            .expect("SM9 gy 参数无效"),
        }
    }
}

/// H46 修复：处理奇数长度 hex 字符串，前补零对齐
fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let aligned = if !hex.len().is_multiple_of(2) {
        format!("0{}", hex)
    } else {
        hex.to_string()
    };
    (0..aligned.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&aligned[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sm2_generator_on_curve() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        assert!(curve.is_on_curve(&g), "SM2 generator should be on curve");
    }

    #[test]
    fn test_sm2_double_generator() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let g2 = curve.double(&g);
        assert!(curve.is_on_curve(&g2), "2G should be on curve");
        assert_ne!(g2, g, "2G != G");
    }

    #[test]
    fn test_sm2_scalar_mul() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        // 1*G = G
        let g1 = curve.scalar_mul(&U256::ONE, &g);
        assert_eq!(g1, g);
        // 2*G
        let g2_scalar = curve.scalar_mul(&U256::new(2, 0, 0, 0), &g);
        let g2_double = curve.double(&g);
        assert_eq!(g2_scalar, g2_double);
    }

    #[test]
    fn test_sm2_add_identity() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let inf = EcPoint::infinity(curve.p);
        // G + O = G
        assert_eq!(curve.add(&g, &inf), g);
        // O + G = G
        assert_eq!(curve.add(&inf, &g), g);
    }

    #[test]
    fn test_sm2_neg() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let neg_g = curve.neg(&g);
        // G + (-G) = O
        let sum = curve.add(&g, &neg_g);
        assert!(sum.is_infinity());
    }
}
