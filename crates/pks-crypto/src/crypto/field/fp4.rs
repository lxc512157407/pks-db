//! 四次扩域 GF(p^4) 实现
//!
//! 元素形式 a + b·v，v² = u（u 是 Fp2 生成元，u² = -2）
//! SM9 配对运算的 cyclotomic 优化可能需要此类型。
//!
//! 实现成熟度: [Partial]（域算术已实现，独立 KAT 较少，正确性依赖 SM9 配对链路验证）

use super::super::big_int::U256;
use super::fp::Fp2;

/// 四次扩域元素 a + b·v
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp4 {
    pub a: Fp2, // 实部
    pub b: Fp2, // 虚部
}

impl Fp4 {
    /// 零元
    pub fn zero(p: U256) -> Self {
        Self {
            a: Fp2::zero(p),
            b: Fp2::zero(p),
        }
    }

    /// 单位元
    pub fn one(p: U256) -> Self {
        Self {
            a: Fp2::one(p),
            b: Fp2::zero(p),
        }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.a.is_zero() && self.b.is_zero()
    }

    /// 加法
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

    /// 乘法：(a + bv)(c + dv) = (ac + bd·v²) + (ad + bc)v，v² = u
    ///
    /// bd·v² = bd·u，通过 Fp2::mul_by_i() 计算（u² = -2）
    pub fn mul(&self, other: &Self) -> Self {
        let ac = self.a.mul(&other.a);
        let bd = self.b.mul(&other.b);
        let ad = self.a.mul(&other.b);
        let bc = self.b.mul(&other.a);
        // S4 修复：bd * v² = bd * u，必须用 mul_by_i()（返回 -2b + au），
        // 而非手工 Fp2::new(-b, a)（缺少因子 2）
        let bd_times_u = bd.mul_by_i();
        Self {
            a: ac.add(&bd_times_u),
            b: ad.add(&bc),
        }
    }

    /// 取负
    pub fn neg(&self) -> Self {
        Self {
            a: self.a.neg(),
            b: self.b.neg(),
        }
    }

    /// 乘法逆元：(a + bv)^(-1) = (a - bv) / (a² - b²·v²)
    ///
    /// v² = u，b²·v² = b²·u 通过 Fp2::mul_by_i() 计算
    pub fn inv(&self) -> Self {
        let a2 = self.a.sqr();
        let b2 = self.b.sqr();
        // S4 修复：b² * v² = b² * u，必须用 mul_by_i()
        let b2_times_u = b2.mul_by_i();
        let norm = a2.sub(&b2_times_u);
        let norm_inv = norm.inv();
        Self {
            a: self.a.mul(&norm_inv),
            b: self.b.neg().mul(&norm_inv),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::big_int::U256;
    use crate::crypto::field::fp::Fp;

    /// SM2 曲线 p（测试域模数）
    fn p() -> U256 {
        U256::new(
            0xFFFFFFFEFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFFFFFFFFFF,
            0xFFFFFFFEFFFFFFFF,
        )
    }

    fn fp2(a: u64, b: u64) -> Fp2 {
        Fp2::new(
            Fp::new(U256::new(a, 0, 0, 0), p()),
            Fp::new(U256::new(b, 0, 0, 0), p()),
        )
    }

    fn fp4(a_re: u64, a_im: u64, b_re: u64, b_im: u64) -> Fp4 {
        Fp4 {
            a: fp2(a_re, a_im),
            b: fp2(b_re, b_im),
        }
    }

    // === 零一元 ===

    #[test]
    fn zero_one_identities() {
        let x = fp4(3, 5, 7, 11);
        assert!(Fp4::zero(p()).is_zero());
        assert!(!x.is_zero());
        // x + 0 = x；x * 1 = x；x * 0 = 0
        assert_eq!(x.add(&Fp4::zero(p())), x);
        assert_eq!(x.mul(&Fp4::one(p())), x);
        assert!(x.mul(&Fp4::zero(p())).is_zero());
    }

    // === 加减 ===

    #[test]
    fn add_commutative_sub_is_inverse() {
        let x = fp4(1, 2, 3, 4);
        let y = fp4(5, 6, 7, 8);
        assert_eq!(x.add(&y), y.add(&x));
        assert!(x.sub(&x).is_zero());
        assert_eq!(x.add(&y).sub(&y), x, "(x+y)-y = x");
    }

    #[test]
    fn neg_adds_to_zero() {
        let x = fp4(9, 13, 21, 34);
        assert!(x.add(&x.neg()).is_zero());
    }

    // === 乘法（含 S4 修复回归）===

    #[test]
    fn mul_commutative_and_distributive() {
        let x = fp4(2, 3, 5, 7);
        let y = fp4(11, 13, 17, 19);
        let z = fp4(23, 29, 31, 37);
        assert_eq!(x.mul(&y), y.mul(&x));
        assert_eq!(x.mul(&y.add(&z)), x.mul(&y).add(&x.mul(&z)));
    }

    #[test]
    fn mul_uses_mul_by_i_s4_regression() {
        // S4 修复回归锚：bd·v² = bd·u = mul_by_i(bd)（u²=-2 即 -2bd 分量）
        // 构造 a=0、b≠0 的纯虚元素 x = b·v，x² = b²·v² = mul_by_i(b²)
        let x = Fp4 {
            a: Fp2::zero(p()),
            b: fp2(3, 4),
        };
        let x2 = x.mul(&x);
        let expect = fp2(3, 4).sqr().mul_by_i();
        assert_eq!(x2.a, expect);
        // 手工推：b²=3²+4²u²=25+16·(-2)=-7（mod p）→ mul_by_i(b²)：
        // u²=-2 ⇒ mul_by_i 映射 (a,b)→(-2b, a) ⇒ 期望 a'=-2·(-7)=14 分量
        // 若实现错用 Fp2::new(-b, a)（缺因子 2）会得 7——不等于 14
        assert_ne!(x2.a.a, fp2(3, 4).sqr().b.neg(), "S4：必须含因子 2");
    }

    // === 逆元 ===

    #[test]
    fn inv_times_self_equals_one() {
        let x = fp4(2, 3, 5, 7);
        let inv = x.inv();
        assert_eq!(x.mul(&inv), Fp4::one(p()));
        // 逆元的逆元 = 自身
        assert_eq!(inv.inv(), x);
    }

    #[test]
    fn inv_of_one_is_one() {
        assert_eq!(Fp4::one(p()).inv(), Fp4::one(p()));
    }

    // === 综合域公理（结合律）===

    #[test]
    fn mul_associative() {
        let x = fp4(2, 3, 5, 7);
        let y = fp4(11, 13, 17, 19);
        let z = fp4(23, 29, 31, 37);
        assert_eq!(x.mul(&y).mul(&z), x.mul(&y.mul(&z)));
    }
}
