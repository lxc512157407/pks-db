//! G2 点运算辅助函数：十六进制解析、Fp/Fp2 平方根与 Legendre 符号。
//!
//! 这些函数服务于 `g2` 模块的生成元构造与 hash-to-curve 流程，
//! 不属于 G2 对外公开的运算接口，故独立于此文件。
//!
//! 实现成熟度: [Partial]（辅助 G2 运算，与 `g2.rs` 同属 SM9 配对链路，整体成熟度受 `ec2_double` bug 影响）

use super::super::big_int::U256;
use super::super::ec::Sm9Curve;
use super::super::field::{Fp, Fp2};

/// 从十六进制字符串解析 U256
pub(crate) fn u256_from_hex(hex: &str) -> U256 {
    let bytes = hex_to_bytes(hex);
    U256::from_bytes_be(&bytes).unwrap_or(U256::ZERO)
}

/// 十六进制字符串转字节
fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let hex = hex.strip_prefix("0x").unwrap_or(hex);
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    let mut i = 0;
    let chars: Vec<char> = hex.chars().collect();
    if !chars.len().is_multiple_of(2) {
        bytes.push(u8::from_str_radix(&chars[0..1].iter().collect::<String>(), 16).unwrap_or(0));
        i = 1;
    }
    while i < chars.len() {
        let byte = u8::from_str_radix(&chars[i..i + 2].iter().collect::<String>(), 16).unwrap_or(0);
        bytes.push(byte);
        i += 2;
    }
    bytes
}

/// Fp2 平方根（尝试性计算）
///
/// 返回 Some(sqrt) 如果存在平方根，None 否则。
/// 使用指数方法：y = x^((p+1)/4)
/// 适用于 p ≡ 3 (mod 4) 的情况（SM9 满足此条件）
pub(crate) fn fp2_sqrt(a: &Fp2, curve: &Sm9Curve) -> Option<Fp2> {
    let p = curve.p;

    // 对于 Fp2 = Fp[i]/(i²+1)，平方根计算更复杂
    // 使用 norm 方法：如果 N(a) = a * conj(a) 是 Fp 的平方，则 a 是 Fp2 的平方
    let norm = a.a.sqr().add(&a.b.sqr());

    // 检查 norm 是否为 Fp 的二次剩余
    let legendre = fp_legendre(&norm, curve);
    if legendre != 1 {
        return None;
    }

    // 计算 norm 的平方根
    let norm_sqrt = fp_sqrt(&norm, curve)?;

    // 计算 a 的平方根
    // 方法：(a + norm_sqrt) / 2 的平方根
    let two_inv = Fp::new(U256::new(2, 0, 0, 0), p).inv();

    // 尝试方法 1：直接计算
    let alpha = a.a.add(&norm_sqrt).mul(&two_inv);

    // alpha 的平方根
    let alpha_sqrt = fp_sqrt(&alpha, curve)?;

    let x0 = alpha_sqrt;
    let x1 = a.b.mul(&two_inv).mul(&x0.inv());

    let result = Fp2::new(x0, x1);

    // 验证
    if result.sqr() == *a {
        Some(result)
    } else {
        // 尝试另一个根
        let result2 = Fp2::new(x0.neg(), x1.neg());
        if result2.sqr() == *a {
            Some(result2)
        } else {
            None
        }
    }
}

/// U256 右移 n 位
fn shr_n(x: &U256, n: u32) -> U256 {
    let mut result = *x;
    for _ in 0..n {
        result = result.shr1();
    }
    result
}

/// Fp 平方根（指数方法）
///
/// 对于 p ≡ 3 (mod 4)，sqrt(a) = a^((p+1)/4)
fn fp_sqrt(a: &Fp, curve: &Sm9Curve) -> Option<Fp> {
    let p = curve.p;

    // 检查是否为零
    if a.is_zero() {
        return Some(*a);
    }

    // 计算 (p+1)/4
    let p_plus_1 = p.add_mod256(&U256::ONE);
    let exp = shr_n(&p_plus_1, 2);

    // 使用 U256::pow_mod 代替 mod_pow
    let result_v = a.v.pow_mod(&exp, &p);
    let result = Fp::new(result_v, p);

    // 验证
    if result.sqr() == *a {
        Some(result)
    } else {
        None
    }
}

/// Legendre 符号
///
/// 返回 1 如果 a 是二次剩余，-1 如果是非剩余，0 如果 a=0
fn fp_legendre(a: &Fp, curve: &Sm9Curve) -> i32 {
    let p = curve.p;

    if a.is_zero() {
        return 0;
    }

    // 计算 a^((p-1)/2) mod p
    let p_minus_1 = p.sub_mod256(&U256::ONE);
    let exp = shr_n(&p_minus_1, 1);
    let result = a.v.pow_mod(&exp, &p);

    if result == U256::ONE {
        1
    } else {
        -1
    }
}
