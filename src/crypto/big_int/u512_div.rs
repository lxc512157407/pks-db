//! 512 位大数除法运算模块
//!
//! 包含 U512 的除法、模约简等重量级运算，
//! 以及辅助的比较和减法函数。

use super::{U256, U512};

impl U512 {
    /// 512/256 除法：返回 (商, 余数)
    /// 商可能超过 U256 范围，所以用 U512 表示
    pub fn div_rem(&self, divisor: &U256) -> (U512, U256) {
        // Knuth Algorithm D (schoolbook long division)
        let mut remainder = [0u64; 8];
        remainder.copy_from_slice(&self.words);
        let mut quotient = [0u64; 8];

        // 从最高位开始逐位减
        for _i in (0..256u32).rev() {
            // 左移 quotient 1 位
            let _carry_q = quotient[7] >> 63;
            for j in (1..8).rev() {
                quotient[j] = (quotient[j] << 1) | (quotient[j - 1] >> 63);
            }
            quotient[0] <<= 1;

            // 左移 remainder 1 位
            let carry_r = remainder[7] >> 63;
            for j in (1..8).rev() {
                remainder[j] = (remainder[j] << 1) | (remainder[j - 1] >> 63);
            }
            remainder[0] <<= 1;

            if carry_r != 0 {
                remainder[0] |= 1;
            }

            // 尝试减去除数（256-bit，放在低 4 个 word）
            let ge = {
                let mut is_ge = true;
                for j in (4..8).rev() {
                    if remainder[j] > 0 {
                        break;
                    }
                }
                let mut high_zero = true;
                for r in &remainder[4..8] {
                    if *r != 0 {
                        high_zero = false;
                        break;
                    }
                }
                if !high_zero {
                    is_ge = true;
                } else {
                    for j in (0..4).rev() {
                        if remainder[j] > divisor.words[j] {
                            break;
                        }
                        if remainder[j] < divisor.words[j] {
                            is_ge = false;
                            break;
                        }
                    }
                }
                is_ge
            };

            if ge {
                // remainder -= divisor
                let mut borrow = 0u64;
                for (r, &d) in remainder.iter_mut().take(4).zip(&divisor.words) {
                    let a = *r as u128;
                    let b = d as u128 + borrow as u128;
                    if a >= b {
                        *r = (a - b) as u64;
                        borrow = 0;
                    } else {
                        *r = ((a + (1u128 << 64)) - b) as u64;
                        borrow = 1;
                    }
                }
                // 传播 borrow 到高 4 个 word
                for r in &mut remainder[4..8] {
                    if borrow == 0 {
                        break;
                    }
                    if *r >= borrow {
                        *r -= borrow;
                        borrow = 0;
                    } else {
                        *r = r.wrapping_sub(borrow);
                        borrow = 1;
                    }
                }
                quotient[0] |= 1;
            }
        }

        (
            Self { words: quotient },
            U256::new(remainder[0], remainder[1], remainder[2], remainder[3]),
        )
    }

    /// 1024/256 除法：1024 位被除数 (hi, lo) 除以 256 位 divisor
    /// 返回 (商的低 512 位, 余数)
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
            quotient[0] <<= 1;

            // 左移 dividend 1 位
            let _top_bit = dividend[15] >> 63;
            for j in (1..16).rev() {
                dividend[j] = (dividend[j] << 1) | (dividend[j - 1] >> 63);
            }
            dividend[0] <<= 1;

            // 检查 dividend >= divisor
            let can_sub = {
                let mut high_all_zero = true;
                for d in &dividend[4..16] {
                    if *d != 0 {
                        high_all_zero = false;
                        break;
                    }
                }
                if !high_all_zero {
                    true
                } else {
                    let mut ge = true;
                    for j in (0..4).rev() {
                        if dividend[j] > divisor.words[j] {
                            break;
                        }
                        if dividend[j] < divisor.words[j] {
                            ge = false;
                            break;
                        }
                    }
                    ge
                }
            };

            if can_sub {
                // dividend -= divisor
                let mut borrow = 0u64;
                for (d, &w) in dividend.iter_mut().take(4).zip(&divisor.words) {
                    let a = *d as u128;
                    let b = w as u128 + borrow as u128;
                    if a >= b {
                        *d = (a - b) as u64;
                        borrow = 0;
                    } else {
                        *d = ((a + (1u128 << 64)) - b) as u64;
                        borrow = 1;
                    }
                }
                // 传播 borrow
                for d in &mut dividend[4..16] {
                    if borrow == 0 {
                        break;
                    }
                    if *d >= borrow {
                        *d -= borrow;
                        borrow = 0;
                    } else {
                        *d = d.wrapping_sub(borrow);
                        borrow = 1;
                    }
                }
                quotient[0] |= 1;
            }
        }

        let q_lo = U512 {
            words: [
                quotient[0],
                quotient[1],
                quotient[2],
                quotient[3],
                quotient[4],
                quotient[5],
                quotient[6],
                quotient[7],
            ],
        };
        let rem = U256::new(dividend[0], dividend[1], dividend[2], dividend[3]);
        (q_lo, rem)
    }

    /// 模约简：使用逐字减法实现 512-bit mod 256-bit
    pub fn mod_reduce(&self, p: &U256) -> U256 {
        let mut r = [0u64; 8];
        r.copy_from_slice(&self.words);

        // 从最高位开始，逐位尝试减 p<<i
        for i in (0..256u32).rev() {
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
pub(crate) fn cmp_u512(a: &[u64; 8], b: &[u64; 8]) -> i32 {
    for i in (0..8).rev() {
        if a[i] > b[i] {
            return 1;
        }
        if a[i] < b[i] {
            return -1;
        }
    }
    0
}

/// U512 减法：a -= b（假设 a >= b）
pub(crate) fn sub_u512(a: &mut [u64; 8], b: &[u64; 8]) {
    let mut borrow = 0u64;
    for i in 0..8 {
        let (diff1, b1) = a[i].overflowing_sub(b[i]);
        let (diff2, b2) = diff1.overflowing_sub(borrow);
        a[i] = diff2;
        borrow = (b1 as u64) + (b2 as u64);
    }
}
