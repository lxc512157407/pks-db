//! 512-bit 定长无符号整数 — 纯 Rust 实现
//!
//! 用于 256×256 乘法的中间结果、大数除法等。
//! 内部用 [u64; 8] 表示（小端序，低位在前）。
//!
//! 实现成熟度: [Full]

use std::fmt;

use crate::error::{PksError, PksResult};

use super::U256;

/// 512-bit 无符号整数（小端序：words[0] 是最低位）
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct U512 {
    pub words: [u64; 8],
}

impl fmt::Debug for U512 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = self.to_bytes_be();
        let hex: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
        write!(f, "U512({})", hex)
    }
}

impl U512 {
    /// 全零
    pub const ZERO: Self = Self { words: [0; 8] };
    /// 1
    pub const ONE: Self = Self {
        words: [1, 0, 0, 0, 0, 0, 0, 0],
    };

    /// 从两个 U256 拼接构造：hi 是高 256 位，lo 是低 256 位
    pub fn from_u256(hi: U256, lo: U256) -> Self {
        Self {
            words: [
                lo.words[0],
                lo.words[1],
                lo.words[2],
                lo.words[3],
                hi.words[0],
                hi.words[1],
                hi.words[2],
                hi.words[3],
            ],
        }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.words == [0; 8]
    }

    /// 512 位加法（mod 2^512）
    pub fn add(&self, other: &Self) -> Self {
        let mut carry = 0u64;
        let mut result = [0u64; 8];
        for ((r, &a), &b) in result.iter_mut().zip(&self.words).zip(&other.words) {
            let sum = a as u128 + b as u128 + carry as u128;
            *r = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 512 位减法（mod 2^512，假设 self >= other）
    pub fn sub(&self, other: &Self) -> Self {
        let mut borrow = 0u64;
        let mut result = [0u64; 8];
        for ((r, &a), &b) in result.iter_mut().zip(&self.words).zip(&other.words) {
            let a = a as u128;
            let b = b as u128 + borrow as u128;
            if a >= b {
                *r = (a - b) as u64;
                borrow = 0;
            } else {
                *r = ((a + (1u128 << 64)) - b) as u64;
                borrow = 1;
            }
        }
        Self { words: result }
    }

    /// 从大端序字节切片构造
    pub fn from_bytes_be(bytes: &[u8]) -> PksResult<Self> {
        if bytes.len() > 64 {
            return Err(PksError::ValidationError(format!(
                "U512: input too long, expected <= 64 bytes, got {}",
                bytes.len()
            )));
        }
        let mut padded = [0u8; 64];
        padded[64 - bytes.len()..].copy_from_slice(bytes);
        Ok(Self {
            words: [
                u64::from_be_bytes(padded[56..64].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[48..56].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[40..48].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[32..40].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[24..32].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[16..24].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[8..16].try_into().expect("padded 定长 8 字节切片")),
                u64::from_be_bytes(padded[0..8].try_into().expect("padded 定长 8 字节切片")),
            ],
        })
    }

    /// 转为 64 字节大端序
    pub fn to_bytes_be(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for i in 0..8 {
            let be = self.words[7 - i].to_be_bytes();
            out[i * 8..(i + 1) * 8].copy_from_slice(&be);
        }
        out
    }

    /// 获取第 i 位（bit 0 = 最低位）
    pub fn bit(&self, i: u32) -> bool {
        if i >= 512 {
            return false;
        }
        let word_idx = (i / 64) as usize;
        let bit_idx = i % 64;
        (self.words[word_idx] >> bit_idx) & 1 == 1
    }

    /// 有效位数（最高 1-bit 的位置 + 1）
    pub fn bit_len(&self) -> u32 {
        for i in (0..8).rev() {
            if self.words[i] != 0 {
                return (i as u32) * 64 + (64 - self.words[i].leading_zeros());
            }
        }
        0
    }

    /// 512x512 → 1024-bit 乘法，返回 (高位 U512, 低位 U512)
    pub fn mul_wide(&self, other: &Self) -> (U512, U512) {
        let mut result = [0u64; 16];
        for i in 0..8 {
            let mut carry: u128 = 0;
            for j in 0..8 {
                let prod = (self.words[i] as u128) * (other.words[j] as u128)
                    + (result[i + j] as u128)
                    + carry;
                result[i + j] = prod as u64;
                carry = prod >> 64;
            }
            result[i + 8] = carry as u64;
        }
        let lo = U512 {
            words: [
                result[0], result[1], result[2], result[3], result[4], result[5], result[6],
                result[7],
            ],
        };
        let hi = U512 {
            words: [
                result[8], result[9], result[10], result[11], result[12], result[13], result[14],
                result[15],
            ],
        };
        (hi, lo)
    }

    /// 比较 self 和 other：返回 Ordering
    pub fn compare(&self, other: &Self) -> std::cmp::Ordering {
        for i in (0..8).rev() {
            if self.words[i] > other.words[i] {
                return std::cmp::Ordering::Greater;
            }
            if self.words[i] < other.words[i] {
                return std::cmp::Ordering::Less;
            }
        }
        std::cmp::Ordering::Equal
    }
}
