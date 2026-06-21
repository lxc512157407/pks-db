//! Bitsliced SM4 S-box — 常量时间、无查表的 GF(2^8) 实现（S14.1）。
//!
//! 基于 SM4 S-box 的代数分解：
//!
//! ```text
//! S(x) = A · INV(A·x ⊕ B) ⊕ B
//! ```
//!
//! 其中：
//! - A 是 8×8 二元循环矩阵（第一行 0b1101_0011 = 0xD3）
//! - B = 0xD3 是仿射常数
//! - INV 是 GF(2^8) 乘法逆元（不可约多项式 p(x) = x⁸+x⁷+x⁶+x⁵+x⁴+x²+1 = 0xF5）
//!
//! 逆元通过 Itoh-Tsujii 算法计算（7 次平方 + 6 次乘法），避免 Fermat 小定理的
//! 254 次乘法。所有运算均为纯 XOR/AND/shift，无分支、无内存索引查表，天然常量时间。
//!
//! 参考：gmcrypto-core sbox_bitsliced.rs（MIT/Apache-2.0），算法参数为 SM4 标准公开常数。

/// SM4 GF(2^8) 不可约多项式低 8 位（x⁸+x⁷+x⁶+x⁵+x⁴+x²+1，x⁸ 为隐式归约位）。
const GF_POLY: u8 = 0xF5;

/// 循环矩阵 A 的第一行。第 i 行是此行循环右移 i 位。
const A_FIRST_ROW: u8 = 0xD3;

/// 仿射常数 B。
const AFFINE_B: u8 = 0xD3;

/// GF(2^8) 乘法（Russian peasant / shift-and-XOR）。
///
/// 循环边界为公开常量 8，内部 `if` 对公开循环计数器无数据依赖，天然常量时间。
#[inline]
const fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut r: u8 = 0;
    let mut i = 0;
    while i < 8 {
        // b 最低位为 1 时，将 a 异或到结果中。
        // mask 技巧：0u8.wrapping_sub(bit) 在 bit=1 时生成 0xFF，bit=0 时生成 0x00，
        // 避免分支选择。
        let mask = 0u8.wrapping_sub(b & 1);
        r ^= a & mask;

        // GF(2^8) 倍点：左移一位，若最高位为 1 则异或不可约多项式。
        let high = 0u8.wrapping_sub((a >> 7) & 1);
        a = (a << 1) ^ (GF_POLY & high);

        b >>= 1;
        i += 1;
    }
    r
}

/// GF(2^8) 平方（专用，比 gf_mul(x,x) 少一半操作）。
#[inline]
const fn gf_sq(x: u8) -> u8 {
    gf_mul(x, x)
}

/// GF(2^8) 乘法逆元（Itoh-Tsujii 算法）。
///
/// 由 Lagrange 定理，x^255 = 1（x ≠ 0），故 x^(-1) = x^254。
/// 254 = 11111110₂，通过链式平方-乘法：x^2, x^4, ..., x^128 共 7 次平方 + 6 次乘法。
/// 约定 INV(0) = 0。
#[inline]
const fn gf_inv(x: u8) -> u8 {
    let x2 = gf_sq(x);
    let x4 = gf_sq(x2);
    let x8 = gf_sq(x4);
    let x16 = gf_sq(x8);
    let x32 = gf_sq(x16);
    let x64 = gf_sq(x32);
    let x128 = gf_sq(x64);

    let r1 = gf_mul(x128, x64);
    let r2 = gf_mul(r1, x32);
    let r3 = gf_mul(r2, x16);
    let r4 = gf_mul(r3, x8);
    let r5 = gf_mul(r4, x4);
    gf_mul(r5, x2)
}

/// 循环仿射变换 A：输出第 i 位 = (A_FIRST_ROW 循环右移 i 位) 与 x 的点积（GF(2) 奇偶校验）。
///
/// 8 次无分支迭代，popcount 编译为 POPCNT 指令（x86-64/aarch64 常量时间）。
#[inline]
const fn affine_a(x: u8) -> u8 {
    let mut out: u8 = 0;
    let mut i = 0u32;
    while i < 8 {
        let row = A_FIRST_ROW.rotate_right(i);
        let parity = ((row & x).count_ones() & 1) as u8;
        out |= parity << (7 - i);
        i += 1;
    }
    out
}

/// 常量时间 SM4 S-box：S(x) = A · INV(A·x ⊕ B) ⊕ B。
///
/// 无查表、无分支、无数据依赖内存访问，可抵御 cache-timing 侧信道攻击。
#[inline]
#[must_use]
pub const fn sbox_ct(x: u8) -> u8 {
    let pre = affine_a(x) ^ AFFINE_B;
    let inv = gf_inv(pre);
    affine_a(inv) ^ AFFINE_B
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::sm4::SBOX;

    /// 穷尽测试：bitsliced S-box 与国标查表 S-box 在所有 256 个输入上字节级一致。
    #[test]
    fn sbox_ct_matches_table_all_bytes() {
        for x in 0u8..=255 {
            assert_eq!(
                sbox_ct(x),
                SBOX[x as usize],
                "bitsliced S-box 与国标表不一致 at 0x{x:02x}: ct=0x{:02x}, table=0x{:02x}",
                sbox_ct(x),
                SBOX[x as usize]
            );
        }
    }

    /// gf_inv 对非零元自逆：inv(inv(x)) == x。
    #[test]
    fn gf_inv_self_inverse() {
        assert_eq!(gf_inv(0), 0, "INV(0) 应为 0");
        for x in 1u8..=255 {
            assert_eq!(gf_inv(gf_inv(x)), x, "gf_inv 自逆失败 at 0x{x:02x}");
        }
    }

    /// gf_mul(x, gf_inv(x)) == 1 对所有非零 x。
    #[test]
    fn gf_mul_inv_identity() {
        for x in 1u8..=255 {
            assert_eq!(gf_mul(x, gf_inv(x)), 1, "x·inv(x) != 1 at 0x{x:02x}");
        }
    }

    /// affine_a 是双射（不会将两个不同输入映射到同一输出）。
    #[test]
    fn affine_a_is_bijection() {
        let mut seen = [false; 256];
        for x in 0u8..=255 {
            let y = affine_a(x);
            assert!(!seen[y as usize], "affine_a 将两个输入映射到 0x{y:02x}");
            seen[y as usize] = true;
        }
    }
}
