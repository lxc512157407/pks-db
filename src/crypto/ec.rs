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
            )),
            a: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFC",
            )),
            b: U256::from_bytes_be(&hex_to_bytes(
                "28E9FA9E9D9F5E344D5A9E4BCF6509A7F39789F515AB8F92DDBCBD414D940E93",
            )),
            n: U256::from_bytes_be(&hex_to_bytes(
                "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFF7203DF6B21C6052B53BBF40939D54123",
            )),
            gx: U256::from_bytes_be(&hex_to_bytes(
                "32C4AE2C1F1981195F9904466A39C9948FE30BBFF2660BE1715A4589334C74C7",
            )),
            gy: U256::from_bytes_be(&hex_to_bytes(
                "BC3736A2F4F6779C59BDCEE36B692153D0A9877CC62A474002DF32E52139F0A0",
            )),
        }
    }

    pub fn generator(&self) -> EcPoint {
        EcPoint::new(Fp::new(self.gx, self.p), Fp::new(self.gy, self.p))
    }

    /// 点加法：P + Q
    pub fn add(&self, p1: &EcPoint, p2: &EcPoint) -> EcPoint {
        if p1.is_infinity() {
            return *p2;
        }
        if p2.is_infinity() {
            return *p1;
        }

        let zero = Fp::zero(self.p);

        // 检查是否互为逆元（x 相同，y 相反）
        if p1.x == p2.x {
            if p1.y == zero || p2.y == zero || p1.y.v.add_mod(&p2.y.v, &self.p) == U256::ZERO {
                return EcPoint::infinity(self.p);
            }
            // P == Q → 倍点
            return self.double(p1);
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

    /// 标量乘法：kP（二进制倍点加法）
    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {
        let mut result = EcPoint::infinity(self.p);
        let mut base = *p;
        let mut exp = *k;

        while !exp.is_zero() {
            if exp.is_odd() {
                result = self.add(&result, &base);
            }
            base = self.double(&base);
            exp = exp.shr1();
        }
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
            )),
            b: U256::from_bytes_be(&hex_to_bytes("00000005")),
            n: U256::from_bytes_be(&hex_to_bytes(
                "B640000002A3A6F1D603AB4FF58EC74421F168014206B526DBD90F20B3D57A5",
            )),
            gx: U256::from_bytes_be(&hex_to_bytes(
                "93DE051D62BF718FF5ED0704487D01D6E1E4086909DC3280E8C4E4817C66DDDF",
            )),
            gy: U256::from_bytes_be(&hex_to_bytes(
                "21FE8DDA4F21E607631065125C395BBC1C1C00CBFA6024350C464CD70A3EA616",
            )),
        }
    }
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .filter_map(|i| {
            let byte_str = &hex[i..i + 2.min(hex.len() - i)];
            u8::from_str_radix(byte_str, 16).ok()
        })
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
