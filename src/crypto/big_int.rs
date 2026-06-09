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
    fn mul_wide(&self, other: &Self) -> U512 {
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

/// 512-bit 中间结果（用于乘法后的模约简）
#[derive(Clone)]
struct U512 {
    words: [u64; 8],
}

impl U512 {
    /// 模约简：使用逐字减法实现 512-bit mod 256-bit
    fn mod_reduce(&self, p: &U256) -> U256 {
        // 将 U512 看作 512-bit 被除数，p 是 256-bit 除数
        // 使用逐位减法（schoolbook long division）
        let mut r = [0u64; 8];
        r.copy_from_slice(&self.words);

        // 将 p 扩展为 512-bit 用于比较和减法
        let _p_ext = {
            let mut pe = [0u64; 8];
            pe[0] = p.words[0];
            pe[1] = p.words[1];
            pe[2] = p.words[2];
            pe[3] = p.words[3];
            pe
        };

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
mod tests {
    use super::*;

    #[test]
    fn test_basic_arithmetic() {
        let a = U256::new(100, 0, 0, 0);
        let b = U256::new(200, 0, 0, 0);
        let sum = a.add_mod256(&b);
        assert_eq!(sum.words[0], 300);

        let diff = b.sub_mod256(&a);
        assert_eq!(diff.words[0], 100);
    }

    #[test]
    fn test_from_bytes_be() {
        // "abc" = 0x616263
        let val = U256::from_bytes_be(&[0x61, 0x62, 0x63]);
        assert_eq!(val.words[0], 0x616263);
        assert_eq!(val.to_hex(), "0000000000000000000000000000000000000000000000000000000000616263");
    }

    #[test]
    fn test_mod_arithmetic() {
        let p = U256::new(23, 0, 0, 0); // p = 23
        let a = U256::new(17, 0, 0, 0);
        let b = U256::new(19, 0, 0, 0);
        // (17 + 19) mod 23 = 36 mod 23 = 13
        let sum = a.add_mod(&b, &p);
        assert_eq!(sum.words[0], 13);
        // (17 * 19) mod 23 = 323 mod 23 = 1
        let prod = a.mul_mod(&b, &p);
        assert_eq!(prod.words[0], 1);
    }

    #[test]
    fn test_inv_mod() {
        let p = U256::new(23, 0, 0, 0);
        let a = U256::new(7, 0, 0, 0);
        let inv = a.inv_mod(&p);
        // 7 * inv ≡ 1 (mod 23) → inv = 10 (因为 7*10=70=3*23+1)
        assert_eq!(inv.words[0], 10);
    }

    #[test]
    fn test_mul_mod_large() {
        // SM2 模数 p 的低 64 位
        let p = U256::new(
            0xFFFFFFFF_00000000,
            0xFFFFFFFF_FFFFFFFF,
            0xFFFFFFFE_FFFFFFFF,
            0xFFFFFFFE_FFFFFFFF,
        );
        let a = U256::new(0x12345678_9ABCDEF0, 0, 0, 0);
        let b = U256::new(0xFEDCBA98_76543210, 0, 0, 0);
        let prod = a.mul_mod(&b, &p);
        assert!(!prod.is_zero());
        assert!(prod.lt(&p));
    }
}
