/// 256-bit 定长无符号整数 — 纯 Rust 实现
///
/// 用于 SM2/SM9 的椭圆曲线运算、有限域运算。
/// 内部用 [u64; 4] 表示（小端序，低位在前）。
///
/// 算法来源：标准大数运算，无专利障碍

use std::fmt;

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
    pub const ONE: Self = Self { words: [1, 0, 0, 0] };

    /// 从 4 个 u64 构造（小端序）
    pub const fn new(a: u64, b: u64, c: u64, d: u64) -> Self {
        Self { words: [a, b, c, d] }
    }

    /// 从字节切片构造（大端序，用于国密标准参数）
    pub fn from_bytes_be(bytes: &[u8]) -> Self {
        assert!(bytes.len() <= 32, "U256: input too long");
        let mut padded = [0u8; 32];
        padded[32 - bytes.len()..].copy_from_slice(bytes);
        Self {
            words: [
                u64::from_be_bytes([padded[24], padded[25], padded[26], padded[27],
                                    padded[28], padded[29], padded[30], padded[31]]),
                u64::from_be_bytes([padded[16], padded[17], padded[18], padded[19],
                                    padded[20], padded[21], padded[22], padded[23]]),
                u64::from_be_bytes([padded[8], padded[9], padded[10], padded[11],
                                    padded[12], padded[13], padded[14], padded[15]]),
                u64::from_be_bytes([padded[0], padded[1], padded[2], padded[3],
                                    padded[4], padded[5], padded[6], padded[7]]),
            ],
        }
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
    pub fn from_u32_slice(input: &[u32]) -> Self {
        assert!(input.len() >= 8, "U256::from_u32_slice: need at least 8 u32");
        Self {
            words: [
                (input[1] as u64) << 32 | (input[0] as u64),
                (input[3] as u64) << 32 | (input[2] as u64),
                (input[5] as u64) << 32 | (input[4] as u64),
                (input[7] as u64) << 32 | (input[6] as u64),
            ],
        }
    }

    /// 转为 8 × u32 小端序（GPU shader 兼容格式）
    pub fn to_u32_slice(&self, output: &mut [u32]) {
        assert!(output.len() >= 8, "U256::to_u32_slice: need at least 8 u32");
        for i in 0..4 {
            output[i * 2] = self.words[i] as u32;
            output[i * 2 + 1] = (self.words[i] >> 32) as u32;
        }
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
        for i in 0..4 {
            let sum = self.words[i] as u128 + other.words[i] as u128 + carry as u128;
            result[i] = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 模 2^256 减法
    pub fn sub_mod256(&self, other: &Self) -> Self {
        let mut borrow = 0u64;
        let mut result = [0u64; 4];
        for i in 0..4 {
            let a = self.words[i] as u128;
            let b = other.words[i] as u128 + borrow as u128;
            if a >= b {
                result[i] = (a - b) as u64;
                borrow = 0;
            } else {
                result[i] = ((a + (1u128 << 64)) - b) as u64;
                borrow = 1;
            }
        }
        Self { words: result }
    }

    /// 比较：self < other
    pub fn lt(&self, other: &Self) -> bool {
        for i in (0..4).rev() {
            if self.words[i] < other.words[i] { return true; }
            if self.words[i] > other.words[i] { return false; }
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
    pub fn mul_wide(&self, other: &Self) -> U512 {
        let mut result = [0u64; 8];
        for i in 0..4 {
            let mut carry: u128 = 0;
            for j in 0..4 {
                let prod = (self.words[i] as u128) * (other.words[j] as u128)
                    + (result[i + j] as u128) + carry;
                result[i + j] = prod as u64;
                carry = prod >> 64;
            }
            result[i + 4] = carry as u64;
        }
        U512 { words: result }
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

/// 512-bit 定长无符号整数 — 纯 Rust 实现
///
/// 用于 256×256 乘法的中间结果、大数除法等。
/// 内部用 [u64; 8] 表示（小端序，低位在前）。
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
    pub const ONE: Self = Self { words: [1, 0, 0, 0, 0, 0, 0, 0] };

    /// 从两个 U256 拼接构造：hi 是高 256 位，lo 是低 256 位
    pub fn from_u256(hi: U256, lo: U256) -> Self {
        Self {
            words: [
                lo.words[0], lo.words[1], lo.words[2], lo.words[3],
                hi.words[0], hi.words[1], hi.words[2], hi.words[3],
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
        for i in 0..8 {
            let sum = self.words[i] as u128 + other.words[i] as u128 + carry as u128;
            result[i] = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 512 位减法（mod 2^512，假设 self >= other）
    pub fn sub(&self, other: &Self) -> Self {
        let mut borrow = 0u64;
        let mut result = [0u64; 8];
        for i in 0..8 {
            let a = self.words[i] as u128;
            let b = other.words[i] as u128 + borrow as u128;
            if a >= b {
                result[i] = (a - b) as u64;
                borrow = 0;
            } else {
                result[i] = ((a + (1u128 << 64)) - b) as u64;
                borrow = 1;
            }
        }
        Self { words: result }
    }

    /// 512/256 除法：返回 (商, 余数)
    /// 商可能超过 U256 范围，所以用 U512 表示
    pub fn div_rem(&self, divisor: &U256) -> (U512, U256) {
        // Knuth Algorithm D (schoolbook long division)
        // 将 512-bit 被除数和 256-bit 除数都视为 u32 数组便于实现
        // 但我们直接在 u64 上操作以提高效率

        let mut remainder = [0u64; 8];
        remainder.copy_from_slice(&self.words);
        let mut quotient = [0u64; 8];

        // 从最高位开始逐位减
        for _i in (0..256u32).rev() {
            // 左移 quotient 1 位
            let _carry_q = (quotient[7] >> 63) as u64;
            for j in (1..8).rev() {
                quotient[j] = (quotient[j] << 1) | (quotient[j - 1] >> 63);
            }
            quotient[0] = quotient[0] << 1;

            // 左移 remainder 1 位
            let carry_r = (remainder[7] >> 63) as u64;
            for j in (1..8).rev() {
                remainder[j] = (remainder[j] << 1) | (remainder[j - 1] >> 63);
            }
            remainder[0] = remainder[0] << 1;

            // 将原最高位放入 remainder[0] 的最低位
            // 这里用 carry_r 放入
            if carry_r != 0 {
                remainder[0] |= 1;
            }

            // 尝试减去除数（256-bit，放在低 4 个 word）
            // remainder 是否 >= divisor？
            let ge = {
                let mut is_ge = true;
                for j in (4..8).rev() {
                    if remainder[j] > 0 {
                        break;
                    }
                }
                // 实际比较 remainder[0..4] vs divisor.words[0..4]
                // 先看 remainder[4..8] 是否全零
                let mut high_zero = true;
                for j in 4..8 {
                    if remainder[j] != 0 {
                        high_zero = false;
                        break;
                    }
                }
                if !high_zero {
                    is_ge = true;
                } else {
                    for j in (0..4).rev() {
                        if remainder[j] > divisor.words[j] { break; }
                        if remainder[j] < divisor.words[j] { is_ge = false; break; }
                    }
                }
                is_ge
            };

            if ge {
                // remainder -= divisor
                let mut borrow = 0u64;
                for j in 0..4 {
                    let a = remainder[j] as u128;
                    let b = divisor.words[j] as u128 + borrow as u128;
                    if a >= b {
                        remainder[j] = (a - b) as u64;
                        borrow = 0;
                    } else {
                        remainder[j] = ((a + (1u128 << 64)) - b) as u64;
                        borrow = 1;
                    }
                }
                // 传播 borrow 到高 4 个 word
                for j in 4..8 {
                    if borrow == 0 { break; }
                    if remainder[j] >= borrow {
                        remainder[j] -= borrow;
                        borrow = 0;
                    } else {
                        remainder[j] = remainder[j].wrapping_sub(borrow);
                        borrow = 1;
                    }
                }
                quotient[0] |= 1;
            }
        }

        (Self { words: quotient }, U256::new(remainder[0], remainder[1], remainder[2], remainder[3]))
    }

    /// 从大端序字节切片构造
    pub fn from_bytes_be(bytes: &[u8]) -> Self {
        assert!(bytes.len() <= 64, "U512: input too long");
        let mut padded = [0u8; 64];
        padded[64 - bytes.len()..].copy_from_slice(bytes);
        Self {
            words: [
                u64::from_be_bytes(padded[56..64].try_into().unwrap()),
                u64::from_be_bytes(padded[48..56].try_into().unwrap()),
                u64::from_be_bytes(padded[40..48].try_into().unwrap()),
                u64::from_be_bytes(padded[32..40].try_into().unwrap()),
                u64::from_be_bytes(padded[24..32].try_into().unwrap()),
                u64::from_be_bytes(padded[16..24].try_into().unwrap()),
                u64::from_be_bytes(padded[8..16].try_into().unwrap()),
                u64::from_be_bytes(padded[0..8].try_into().unwrap()),
            ],
        }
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
        if i >= 512 { return false; }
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
                    + (result[i + j] as u128) + carry;
                result[i + j] = prod as u64;
                carry = prod >> 64;
            }
            result[i + 8] = carry as u64;
        }
        let lo = U512 { words: [result[0], result[1], result[2], result[3], result[4], result[5], result[6], result[7]] };
        let hi = U512 { words: [result[8], result[9], result[10], result[11], result[12], result[13], result[14], result[15]] };
        (hi, lo)
    }

    /// 比较 self 和 other：返回 Ordering
    pub fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        for i in (0..8).rev() {
            if self.words[i] > other.words[i] { return std::cmp::Ordering::Greater; }
            if self.words[i] < other.words[i] { return std::cmp::Ordering::Less; }
        }
        std::cmp::Ordering::Equal
    }

    /// 1024/256 除法：1024 位被除数 (hi, lo) 除以 256 位 divisor
    /// 返回 (商的低 512 位, 商的高 512 位, 余数)
    /// 商最多 768 位
    pub fn div_rem_1024(hi: &U512, lo: &U512, divisor: &U256) -> (U512, U256) {
        // 将 1024-bit 被除数表示为 [u64; 16]
        let mut dividend = [0u64; 16];
        dividend[0..8].copy_from_slice(&lo.words);
        dividend[8..16].copy_from_slice(&hi.words);

        let mut quotient = [0u64; 16];

        // 从最高位开始逐位减
        for _i in (0..768u32).rev() {
            // 左移 quotient 1 位
            for j in (1..16).rev() {
                quotient[j] = (quotient[j] << 1) | (quotient[j - 1] >> 63);
            }
            quotient[0] = quotient[0] << 1;

            // 左移 dividend 1 位
            let _top_bit = (dividend[15] >> 63) as u64;
            for j in (1..16).rev() {
                dividend[j] = (dividend[j] << 1) | (dividend[j - 1] >> 63);
            }
            dividend[0] = dividend[0] << 1;
            // top_bit 已丢失 (商 < p^3 所以 top_bit 应该总是 0)

            // 检查 dividend >= divisor
            let can_sub = {
                // 先检查高位 [4..16] 是否全零
                let mut high_all_zero = true;
                for j in 4..16 {
                    if dividend[j] != 0 {
                        high_all_zero = false;
                        break;
                    }
                }
                if !high_all_zero {
                    true
                } else {
                    // 比较低 4 个 word 和 divisor
                    let mut ge = true;
                    for j in (0..4).rev() {
                        if dividend[j] > divisor.words[j] { break; }
                        if dividend[j] < divisor.words[j] { ge = false; break; }
                    }
                    ge
                }
            };

            if can_sub {
                // dividend -= divisor
                let mut borrow = 0u64;
                for j in 0..4 {
                    let a = dividend[j] as u128;
                    let b = divisor.words[j] as u128 + borrow as u128;
                    if a >= b {
                        dividend[j] = (a - b) as u64;
                        borrow = 0;
                    } else {
                        dividend[j] = ((a + (1u128 << 64)) - b) as u64;
                        borrow = 1;
                    }
                }
                // 传播 borrow
                for j in 4..16 {
                    if borrow == 0 { break; }
                    if dividend[j] >= borrow {
                        dividend[j] -= borrow;
                        borrow = 0;
                    } else {
                        dividend[j] = dividend[j].wrapping_sub(borrow);
                        borrow = 1;
                    }
                }
                quotient[0] |= 1;
            }
        }

        let q_lo = U512 { words: [quotient[0], quotient[1], quotient[2], quotient[3], quotient[4], quotient[5], quotient[6], quotient[7]] };
        let rem = U256::new(dividend[0], dividend[1], dividend[2], dividend[3]);
        (q_lo, rem)
    }

    /// 模约简：使用逐字减法实现 512-bit mod 256-bit
    pub fn mod_reduce(&self, p: &U256) -> U256 {
        // 将 U512 看作 512-bit 被除数，p 是 256-bit 除数
        // 使用逐位减法（schoolbook long division）
        let mut r = [0u64; 8];
        r.copy_from_slice(&self.words);

        // 从最高位开始，逐位尝试减 p<<i
        for i in (0..256u32).rev() {
            // 计算 p << i
            let shift_words = (i / 64) as usize;
            let shift_bits = i % 64;

            // 构造 p << i
            let mut shifted = [0u64; 8];
            if shift_words < 8 {
                for j in (0..4).rev() {
                    let dest = j + shift_words;
                    if dest < 8 {
                        if shift_bits == 0 {
                            shifted[dest] = p.words[j];
                        } else {
                            shifted[dest] = p.words[j] << shift_bits;
                            if dest + 1 < 8 {
                                shifted[dest + 1] |= p.words[j] >> (64 - shift_bits);
                            }
                        }
                    }
                }
            }

            // 如果 r >= shifted，则 r -= shifted
            if cmp_u512(&r, &shifted) >= 0 {
                sub_u512(&mut r, &shifted);
            }
        }

        U256::new(r[0], r[1], r[2], r[3])
    }
}

/// 比较两个 U512：返回 1 (a > b), 0 (a == b), -1 (a < b)
fn cmp_u512(a: &[u64; 8], b: &[u64; 8]) -> i32 {
    for i in (0..8).rev() {
        if a[i] > b[i] { return 1; }
        if a[i] < b[i] { return -1; }
    }
    0
}

/// U512 减法：a -= b（假设 a >= b）
fn sub_u512(a: &mut [u64; 8], b: &[u64; 8]) {
    let mut borrow = 0u64;
    for i in 0..8 {
        let (diff1, b1) = a[i].overflowing_sub(b[i]);
        let (diff2, b2) = diff1.overflowing_sub(borrow);
        a[i] = diff2;
        borrow = (b1 as u64) + (b2 as u64);
    }
}

#[cfg(test)]
#[path = "big_int_tests.rs"]
mod big_int_tests;
