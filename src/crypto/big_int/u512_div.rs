//! 512 位大数除法运算模块
//!
//! 包含 U512 的除法、模约简等重量级运算，
//! 以及辅助的比较和减法函数。

use super::{U256, U512};

impl U512 {
    /// 512/256 除法：返回 (商, 余数)
    /// 使用标准二进制长除法（从 MSB 到 LSB 逐位处理）。
    /// B50 修复：原实现将 remainder 移位后的高位 carry_r 回绕到低位，
    /// 导致除法结果错误。改为标准恢复余数除法。
    #[allow(clippy::needless_range_loop)]
    pub fn div_rem(&self, divisor: &U256) -> (U512, U256) {
        // 标准二进制长除法
        // remainder 使用 5 个 word（320-bit），多出的 1 word 用于溢出检测
        let mut rem = [0u64; 5];
        let mut quot = [0u64; 8];

        for i in (0..512).rev() {
            // 余数左移 1 位
            for j in (1..5).rev() {
                rem[j] = (rem[j] << 1) | (rem[j - 1] >> 63);
            }
            rem[0] <<= 1;

            // 从被除数 MSB 端移入下一位
            let word = i / 64;
            let bit = i % 64;
            rem[0] |= (self.words[word] >> bit) & 1;

            // 比较 rem >= divisor
            let ge = if rem[4] != 0 {
                true
            } else {
                let mut cmp = 0i32;
                for j in (0..4).rev() {
                    if rem[j] > divisor.words[j] {
                        cmp = 1;
                        break;
                    }
                    if rem[j] < divisor.words[j] {
                        cmp = -1;
                        break;
                    }
                }
                cmp >= 0
            };

            if ge {
                // rem -= divisor
                let mut borrow = 0u64;
                for j in 0..4 {
                    let (diff, b) = rem[j].overflowing_sub(divisor.words[j]);
                    let (diff2, b2) = diff.overflowing_sub(borrow);
                    rem[j] = diff2;
                    borrow = (b as u64) + (b2 as u64);
                }
                rem[4] = rem[4].wrapping_sub(borrow);
                quot[word] |= 1u64 << bit;
            }
        }

        (
            Self { words: quot },
            U256::new(rem[0], rem[1], rem[2], rem[3]),
        )
    }

    /// 1024/256 除法：1024 位被除数 (hi, lo) 除以 256 位 divisor
    /// 返回 (商的低 512 位, 余数)
    /// B51 修复：原实现使用移位+回绕算法且有截断 bug。
    /// 改为标准二进制长除法，并添加 debug_assert 检测商溢出。
    #[allow(clippy::needless_range_loop)]
    pub fn div_rem_1024(hi: &U512, lo: &U512, divisor: &U256) -> (U512, U256) {
        // 将 1024-bit 被除数表示为 [u64; 16]
        let mut dividend = [0u64; 16];
        dividend[0..8].copy_from_slice(&lo.words);
        dividend[8..16].copy_from_slice(&hi.words);

        // 标准二进制长除法
        // rem 使用 5 个 word（320-bit），多出的 1 word 用于溢出检测
        let mut rem = [0u64; 5];
        let mut quot = [0u64; 16]; // 商最多 768 位，用 16 个 word 存储

        for i in (0..1024).rev() {
            // 余数左移 1 位
            for j in (1..5).rev() {
                rem[j] = (rem[j] << 1) | (rem[j - 1] >> 63);
            }
            rem[0] <<= 1;

            // 从被除数 MSB 端移入下一位
            let word = i / 64;
            let bit = i % 64;
            rem[0] |= (dividend[word] >> bit) & 1;

            // 比较 rem >= divisor
            let ge = if rem[4] != 0 {
                true
            } else {
                let mut cmp = 0i32;
                for j in (0..4).rev() {
                    if rem[j] > divisor.words[j] {
                        cmp = 1;
                        break;
                    }
                    if rem[j] < divisor.words[j] {
                        cmp = -1;
                        break;
                    }
                }
                cmp >= 0
            };

            if ge {
                // rem -= divisor
                let mut borrow = 0u64;
                for j in 0..4 {
                    let (diff, b) = rem[j].overflowing_sub(divisor.words[j]);
                    let (diff2, b2) = diff.overflowing_sub(borrow);
                    rem[j] = diff2;
                    borrow = (b as u64) + (b2 as u64);
                }
                rem[4] = rem[4].wrapping_sub(borrow);
                quot[word] |= 1u64 << bit;
            }
        }

        // 检测商是否超过 512 位（低 8 word 不足以表示）
        debug_assert!(
            quot[8..16].iter().all(|&w| w == 0),
            "div_rem_1024: quotient exceeds 512 bits — caller must ensure dividend < divisor * 2^512"
        );

        let q_lo = U512 {
            words: [
                quot[0], quot[1], quot[2], quot[3], quot[4], quot[5], quot[6], quot[7],
            ],
        };
        let remainder = U256::new(rem[0], rem[1], rem[2], rem[3]);
        (q_lo, remainder)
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
