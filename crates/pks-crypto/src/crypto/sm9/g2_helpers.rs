//! G2 点运算辅助函数：十六进制解析、Fp/Fp2 平方根与 Legendre 符号。
//!
//! 这些函数服务于 `g2` 模块的生成元构造与 hash-to-curve 流程，
//! 不属于 G2 对外公开的运算接口，故独立于此文件。
//!
//! 实现成熟度: [Partial]（辅助 G2 运算，与 `g2.rs` 同属 SM9 配对链路，整体成熟度受 `ec2_double` bug 影响）

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::ec::Sm9Curve;
use super::super::field::Fp2;

/// 从十六进制字符串解析 U256
#[doc(hidden)]
pub fn u256_from_hex(hex: &str) -> U256 {
    let bytes = hex_to_bytes(hex);
    U256::from_bytes_be(&bytes).unwrap_or(U256::ZERO)
}

/// 十六进制字符串转字节
#[doc(hidden)]
pub fn hex_to_bytes(hex: &str) -> Vec<u8> {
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

// A-57 / CV-2-4: 完整 hash-to-G2 仍需按 GM/T 0044-2016 §5.4.3 重做。
// 为保持 deprecated `hash_to_g2` 的编译兼容性，这里保留占位 sqrt，
// 不允许把该路径接入任何密码学操作。
#[doc(hidden)]
pub fn fp2_sqrt(_v: &Fp2, _curve: &Sm9Curve) -> Option<Fp2> {
    None
}
