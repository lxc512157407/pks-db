//! 256-bit 定长无符号整数 — 纯 Rust 实现
//!
//! 用于 SM2/SM9 的椭圆曲线运算、有限域运算。
//! 内部用 [u64; 4] 表示（小端序，低位在前）。
//!
//! 算法来源：标准大数运算，无专利障碍

use std::fmt;

use crate::error::{PksError, PksResult};

/// 256-bit 无符号整数（小端序：words[0] 是最低位）
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct U256 {
    pub words: [u64; 4],
}

impl fmt::Debug for U256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "U256({})", self.to_hex())
    }
}

impl U256 {
    pub const ZERO: Self = Self { words: [0; 4] };
    pub const ONE: Self = Self {
        words: [1, 0, 0, 0],
    };

    /// 从 4 个 u64 构造（小端序）
    pub const fn new(a: u64, b: u64, c: u64, d: u64) -> Self {
        Self {
            words: [a, b, c, d],
        }
    }

    /// 从字节切片构造（大端序，用于国密标准参数）
    pub fn from_bytes_be(bytes: &[u8]) -> PksResult<Self> {
        if bytes.len() > 32 {
            return Err(PksError::ValidationError(format!(
                "U256: input too long, expected <= 32 bytes, got {}",
                bytes.len()
            )));
        }
        let mut padded = [0u8; 32];
        padded[32 - bytes.len()..].copy_from_slice(bytes);
        Ok(Self {
            words: [
                u64::from_be_bytes([
                    padded[24], padded[25], padded[26], padded[27], padded[28], padded[29],
                    padded[30], padded[31],
                ]),
                u64::from_be_bytes([
                    padded[16], padded[17], padded[18], padded[19], padded[20], padded[21],
                    padded[22], padded[23],
                ]),
                u64::from_be_bytes([
                    padded[8], padded[9], padded[10], padded[11], padded[12], padded[13],
                    padded[14], padded[15],
                ]),
                u64::from_be_bytes([
                    padded[0], padded[1], padded[2], padded[3], padded[4], padded[5], padded[6],
                    padded[7],
                ]),
            ],
        })
    }

    /// 转为 32 字节大端序
    pub fn to_bytes_be(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            let be = self.words[3 - i].to_be_bytes();
            out[i * 8..(i + 1) * 8].copy_from_slice(&be);
        }
        out
    }

    /// 转为十六进制字符串
    pub fn to_hex(&self) -> String {
        let bytes = self.to_bytes_be();
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    /// 从 8 × u32 小端序切片构造（GPU shader 兼容格式）
    pub fn from_u32_slice(input: &[u32]) -> PksResult<Self> {
        if input.len() < 8 {
            return Err(PksError::ValidationError(format!(
                "U256::from_u32_slice: need at least 8 u32, got {}",
                input.len()
            )));
        }
        Ok(Self {
            words: [
                (input[1] as u64) << 32 | (input[0] as u64),
                (input[3] as u64) << 32 | (input[2] as u64),
                (input[5] as u64) << 32 | (input[4] as u64),
                (input[7] as u64) << 32 | (input[6] as u64),
            ],
        })
    }

    /// 转为 8 × u32 小端序（GPU shader 兼容格式）
    pub fn to_u32_slice(&self, output: &mut [u32]) -> PksResult<()> {
        if output.len() < 8 {
            return Err(PksError::ValidationError(format!(
                "U256::to_u32_slice: need at least 8 u32, got {}",
                output.len()
            )));
        }
        for i in 0..4 {
            output[i * 2] = self.words[i] as u32;
            output[i * 2 + 1] = (self.words[i] >> 32) as u32;
        }
        Ok(())
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.words == [0; 4]
    }

    /// 最高位是否为 1（用于判断奇偶，即最低有效位）
    pub fn is_odd(&self) -> bool {
        self.words[0] & 1 == 1
    }

    /// 模 2 加法（即异或）
    pub fn xor(&self, other: &Self) -> Self {
        Self {
            words: [
                self.words[0] ^ other.words[0],
                self.words[1] ^ other.words[1],
                self.words[2] ^ other.words[2],
                self.words[3] ^ other.words[3],
            ],
        }
    }

    /// 与运算
    pub fn and(&self, other: &Self) -> Self {
        Self {
            words: [
                self.words[0] & other.words[0],
                self.words[1] & other.words[1],
                self.words[2] & other.words[2],
                self.words[3] & other.words[3],
            ],
        }
    }

    /// 32-bit 循环左移（用于 SM3）
    pub fn rotl32(x: u32, n: u32) -> u32 {
        x.rotate_left(n)
    }

    /// 模 2^256 加法
    pub fn add_mod256(&self, other: &Self) -> Self {
        let mut carry = 0u64;
        let mut result = [0u64; 4];
        for ((r, &a), &b) in result.iter_mut().zip(&self.words).zip(&other.words) {
            let sum = a as u128 + b as u128 + carry as u128;
            *r = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 模 2^256 减法
    pub fn sub_mod256(&self, other: &Self) -> Self {
        let mut borrow = 0u64;
        let mut result = [0u64; 4];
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

    /// 比较：self < other
    pub fn lt(&self, other: &Self) -> bool {
        for i in (0..4).rev() {
            if self.words[i] < other.words[i] {
                return true;
            }
            if self.words[i] > other.words[i] {
                return false;
            }
        }
        false
    }

    /// 比较：self <= other
    pub fn le(&self, other: &Self) -> bool {
        !other.lt(self)
    }

    /// 模 p 加法：(self + other) mod p
    pub fn add_mod(&self, other: &Self, p: &Self) -> Self {
        let sum = self.add_mod256(other);
        // 如果溢出（即 sum < self），或者 sum >= p，则减 p
        if sum.lt(self) || !sum.lt(p) {
            sum.sub_mod256(p)
        } else {
            sum
        }
    }

    /// 模 p 减法：(self - other) mod p
    pub fn sub_mod(&self, other: &Self, p: &Self) -> Self {
        if !self.lt(other) {
            self.sub_mod256(other)
        } else {
            // self < other，先加 p 再减
            p.sub_mod256(other).add_mod256(self)
        }
    }

    /// 模 p 乘法：(self * other) mod p
    pub fn mul_mod(&self, other: &Self, p: &Self) -> Self {
        // 512-bit 乘法，然后模约简
        let product = self.mul_wide(other);
        product.mod_reduce(p)
    }

    /// 256x256 → 512-bit 乘法
    pub fn mul_wide(&self, other: &Self) -> super::U512 {
        let mut result = [0u64; 8];
        for i in 0..4 {
            let mut carry: u128 = 0;
            for j in 0..4 {
                let prod = (self.words[i] as u128) * (other.words[j] as u128)
                    + (result[i + j] as u128)
                    + carry;
                result[i + j] = prod as u64;
                carry = prod >> 64;
            }
            result[i + 4] = carry as u64;
        }
        super::U512 { words: result }
    }

    /// 模 p 平方：(self^2) mod p
    pub fn sqr_mod(&self, p: &Self) -> Self {
        self.mul_mod(self, p)
    }

    /// 模 p 求逆：self^(-1) mod p（费马小定理：a^(p-2) mod p）
    pub fn inv_mod(&self, p: &Self) -> Self {
        self.pow_mod(&p.sub_mod256(&U256::new(2, 0, 0, 0)), p)
    }

    /// 模 p 幂运算：self^exp mod p（二进制平方-乘法）
    pub fn pow_mod(&self, exp: &U256, p: &Self) -> Self {
        let mut result = U256::ONE;
        let mut base = *self;
        for i in 0..256 {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            if (exp.words[word_idx] >> bit_idx) & 1 == 1 {
                result = result.mul_mod(&base, p);
            }
            base = base.sqr_mod(p);
        }
        result
    }

    /// 右移 1 位
    pub fn shr1(&self) -> Self {
        Self {
            words: [
                (self.words[0] >> 1) | (self.words[1] << 63),
                (self.words[1] >> 1) | (self.words[2] << 63),
                (self.words[2] >> 1) | (self.words[3] << 63),
                self.words[3] >> 1,
            ],
        }
    }
}
