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
        // bytes.len() ≤ 64 已校验，右对齐拷贝恒在界内
        if let Some(dst) = padded.get_mut(64 - bytes.len()..) {
            dst.copy_from_slice(bytes);
        }
        // 定长 64 字节数组的 8 字节对齐切片恒存在；ok_or_else 传播解析错误
        let word = |range: std::ops::Range<usize>| -> PksResult<u64> {
            padded
                .get(range)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_be_bytes)
                .ok_or_else(|| PksError::ValidationError(pks_common::i18n::msg("U512: fixed-size slice construction failed", &[])))
        };
        Ok(Self {
            words: [
                word(56..64)?,
                word(48..56)?,
                word(40..48)?,
                word(32..40)?,
                word(24..32)?,
                word(16..24)?,
                word(8..16)?,
                word(0..8)?,
            ],
        })
    }

    /// 转为 64 字节大端序
    pub fn to_bytes_be(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for i in 0..8 {
            // 7-i 与 i*8 恒在界内（i ≤ 7）；get 兜底 0 消除裸索引
            let be = self.words.get(7 - i).copied().unwrap_or(0).to_be_bytes();
            if let Some(dst) = out.get_mut(i * 8..(i + 1) * 8) {
                dst.copy_from_slice(&be);
            }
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
        // i < 512 已拦截，word_idx ≤ 7 恒在界内
        (self.words.get(word_idx).copied().unwrap_or(0) >> bit_idx) & 1 == 1
    }

    /// 有效位数（最高 1-bit 的位置 + 1）
    pub fn bit_len(&self) -> u32 {
        for i in (0..8).rev() {
            let w = self.words.get(i).copied().unwrap_or(0);
            if w != 0 {
                return (i as u32) * 64 + (64 - w.leading_zeros());
            }
        }
        0
    }

    /// 512x512 → 1024-bit 乘法，返回 (高位 U512, 低位 U512)
    pub fn mul_wide(&self, other: &Self) -> (U512, U512) {
        let mut result = [0u64; 16];
        // i/j ∈ 0..8 且 result 长 16，i+j ≤ 14、i+8 ≤ 15 恒在界内；
        // 用 get/get_mut 显式消除裸索引
        for i in 0..8 {
            let mut carry: u128 = 0;
            let a = self.words.get(i).copied().unwrap_or(0);
            for j in 0..8 {
                let b = other.words.get(j).copied().unwrap_or(0);
                let acc = result.get(i + j).copied().unwrap_or(0);
                let prod = (a as u128) * (b as u128) + (acc as u128) + carry;
                if let Some(slot) = result.get_mut(i + j) {
                    *slot = prod as u64;
                }
                carry = prod >> 64;
            }
            if let Some(slot) = result.get_mut(i + 8) {
                *slot = carry as u64;
            }
        }
        let lo = U512 {
            words: [
                result.get(0).copied().unwrap_or(0),
                result.get(1).copied().unwrap_or(0),
                result.get(2).copied().unwrap_or(0),
                result.get(3).copied().unwrap_or(0),
                result.get(4).copied().unwrap_or(0),
                result.get(5).copied().unwrap_or(0),
                result.get(6).copied().unwrap_or(0),
                result.get(7).copied().unwrap_or(0),
            ],
        };
        let hi = U512 {
            words: [
                result.get(8).copied().unwrap_or(0),
                result.get(9).copied().unwrap_or(0),
                result.get(10).copied().unwrap_or(0),
                result.get(11).copied().unwrap_or(0),
                result.get(12).copied().unwrap_or(0),
                result.get(13).copied().unwrap_or(0),
                result.get(14).copied().unwrap_or(0),
                result.get(15).copied().unwrap_or(0),
            ],
        };
        (hi, lo)
    }

    /// 比较 self 和 other：返回 Ordering
    pub fn compare(&self, other: &Self) -> std::cmp::Ordering {
        for i in (0..8).rev() {
            let a = self.words.get(i).copied().unwrap_or(0);
            let b = other.words.get(i).copied().unwrap_or(0);
            if a > b {
                return std::cmp::Ordering::Greater;
            }
            if a < b {
                return std::cmp::Ordering::Less;
            }
        }
        std::cmp::Ordering::Equal
    }
}
