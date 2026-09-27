//! coverage_tests（自 fp12.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

/// 测试用素域 p（小素数便于手算验证：2^61 - 1 梅森素数）
fn test_p() -> U256 {
    U256::from_bytes_be(&{
        let mut b = [0u8; 32];
        b[24] = 0x1F; // 2^61-1 = 0x1FFF_FFFF_FFFF_FFFF... 起始位
        b[25..32].copy_from_slice(&[0xFF; 7]);
        b
    })
    .expect("p")
}

fn small(x: u32) -> U256 {
    U256::from_bytes_be(&{
        let mut b = [0u8; 32];
        b[28..32].copy_from_slice(&x.to_be_bytes());
        b
    })
    .expect("u256")
}

fn fp12_from_ints(a0: u32, a1: u32, b0: u32, b1: u32, p: U256) -> Fp12Mont {
    let fp2_a = Fp2Mont::new(small(a0), small(a1), p.clone());
    let fp2_b = Fp2Mont::new(small(b0), small(b1), p.clone());
    let fp2_c = Fp2Mont::new(small(0), small(0), p.clone());
    let fp6_a = Fp6Mont::new(
        fp2_a.to_u256_pair(),
        fp2_b.to_u256_pair(),
        fp2_c.to_u256_pair(),
        p.clone(),
    );
    let fp6_b = Fp6Mont::new(
        fp2_c.to_u256_pair(),
        fp2_c.to_u256_pair(),
        fp2_c.to_u256_pair(),
        p.clone(),
    );
    Fp12Mont::from_fp6(fp6_a, fp6_b, p)
}

/// 加法交换律：(x + y) == (y + x)
#[test]
fn fp12_add_commutative() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    let y = fp12_from_ints(13, 17, 19, 23, p.clone());
    assert_eq!(x.add(&y), y.add(&x), "加法交换律");
}

/// 零元：x + zero == x
#[test]
fn fp12_additive_identity() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    let zero = Fp12Mont::zero(p);
    assert_eq!(x.add(&zero), x, "x + 0 = x");
}

/// 加法逆元：x + (-x) == 0
#[test]
fn fp12_additive_inverse() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    let zero = Fp12Mont::zero(p);
    assert_eq!(x.add(&x.neg()), zero, "x + (-x) = 0");
}

/// 减法自消：x - x == 0
#[test]
fn fp12_sub_self_is_zero() {
    let p = test_p();
    let x = fp12_from_ints(9, 8, 7, 6, p.clone());
    let zero = Fp12Mont::zero(p);
    assert_eq!(x.sub(&x.clone()), zero);
}

/// 乘法单位元：one · x == x（one 为乘法幺元）
#[test]
fn fp12_multiplicative_identity() {
    let p = test_p();
    let one = Fp12Mont::one(p.clone());
    let x = fp12_from_ints(3, 5, 7, 11, p);
    assert_eq!(one.mul(&x), x, "1 · x = x");
}

/// 乘法交换律
#[test]
fn fp12_mul_commutative() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    let y = fp12_from_ints(13, 17, 19, 23, p.clone());
    assert_eq!(x.mul(&y), y.mul(&x), "乘法交换律");
}

/// 乘法对加法分配律：x·(y+z) == x·y + x·z
#[test]
fn fp12_distributive() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    let y = fp12_from_ints(13, 17, 19, 23, p.clone());
    let z = fp12_from_ints(29, 31, 37, 41, p.clone());
    let lhs = x.mul(&y.add(&z));
    let rhs = x.mul(&y).add(&x.mul(&z));
    assert_eq!(lhs, rhs, "分配律");
}

/// 平方与乘法一致：x² == x·x
#[test]
fn fp12_sqr_equals_mul_self() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    assert_eq!(x.sqr(), x.mul(&x.clone()), "x² = x·x");
}

/// 乘法逆元：x · x⁻¹ == one（x ≠ 0）
#[test]
fn fp12_multiplicative_inverse() {
    let p = test_p();
    let one = Fp12Mont::one(p.clone());
    let x = fp12_from_ints(3, 5, 7, 11, p);
    let x_inv = x.inv();
    assert_eq!(x.mul(&x_inv), one, "x · x⁻¹ = 1");
}

/// 共轭与 Frobenius：conj(x)·x == 范数（在子域）；此处锁 conj 幂等性 conj(conj(x)) == x
#[test]
fn fp12_conjugate_involution() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    assert_eq!(x.conj().conj(), x, "共轭二次幂等");
}

/// 小指数幂：x^0 == one，x^1 == x，x^2 == x·x
#[test]
fn fp12_pow_small_exponents() {
    let p = test_p();
    let one = Fp12Mont::one(p.clone());
    let x = fp12_from_ints(3, 5, 7, 11, p.clone());
    assert_eq!(x.pow(&small(0)), one, "x^0 = 1");
    assert_eq!(x.pow(&small(1)), x.clone(), "x^1 = x");
    assert_eq!(x.pow(&small(2)), x.mul(&x.clone()), "x^2 = x·x");
}

/// to_u256_pair 与 from_fp6 构造往返：分量保真
#[test]
fn fp12_to_u256_pair_fidelity() {
    let p = test_p();
    let x = fp12_from_ints(3, 5, 7, 11, p);
    let (a, _b) = x.to_u256_pair();
    // a 分量第一坐标应为 small(3) 形态（经 Montgomery 逆变换还原后）
    assert_eq!(a.0.0, small(3), "a.0.0 分量保真");
    assert_eq!(a.0.1, small(5), "a.0.1 分量保真");
}

/// p() 访问器返回构造时的素域
#[test]
fn fp12_p_accessor() {
    let p = test_p();
    let x = Fp12Mont::zero(p.clone());
    assert_eq!(x.p(), p);
}
