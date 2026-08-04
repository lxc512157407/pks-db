//! 位打包（bit-packing）压缩工具模块
//!
//! 实现成熟度: [Partial]
//!
//! 提供将整数值数组紧凑存储到 u64 字数组中的能力。
//! 每个值仅占用 ⌈log₂(max+1)⌉ 位，相比固定 64 位存储大幅节省空间。
//!
//! 核心函数：
//! - `bitpack`: 将值数组打包为 u64 数组
//! - `bitunpack`: 从 u64 数组中解包所有值
//! - `bitunpack_one`: 解包单个值（O(1) 随机访问）
//! - `bitunpack_range`: 解包指定范围的值

/// #27 FIX: 安全计算位掩码
/// 当 bits_per_value >= 64 时，`1u64 << 64` 是移位溢出（debug panic / release UB）。
/// bits_per_value == 64 时 mask 应为 u64::MAX（所有位有效）。
#[inline]
fn safe_mask(bits_per_value: u8) -> u64 {
    if bits_per_value >= 64 {
        u64::MAX
    } else {
        (1u64 << bits_per_value) - 1
    }
}

/// 将值数组位打包为 u64 数组
///
/// 每个值用 bits_per_value 位存储，紧凑排列在 u64 数组中，
/// 支持跨 word 边界的值存储。
pub fn bitpack(values: &[u64], bits_per_value: u8) -> Vec<u64> {
    if bits_per_value == 0 || values.is_empty() {
        return Vec::new();
    }
    let bits_per_value = bits_per_value.min(64);

    let total_bits = values.len() * bits_per_value as usize;
    let num_words = total_bits.div_ceil(64);
    let mut packed = vec![0u64; num_words];

    let mask = safe_mask(bits_per_value);

    for (i, &val) in values.iter().enumerate() {
        let bit_offset = i * bits_per_value as usize;
        let word_idx = bit_offset / 64;
        let bit_in_word = bit_offset % 64;

        let v = val & mask;

        packed[word_idx] |= v << bit_in_word;

        // 跨 word 边界处理
        let bits_in_first_word = 64 - bit_in_word;
        if bits_per_value as usize > bits_in_first_word {
            let _overflow_bits = bits_per_value as usize - bits_in_first_word;
            if word_idx + 1 < packed.len() {
                packed[word_idx + 1] |= v >> bits_in_first_word;
            }
        }
    }

    packed
}

/// 跨 word 边界的位解包辅助函数 — bitunpack / bitunpack_one 共享
#[inline]
fn unpack_cross_word(
    packed: &[u64],
    word_idx: usize,
    bit_in_word: usize,
    mask: u64,
    bits_per_value: u8,
) -> u64 {
    let mut val = (packed[word_idx] >> bit_in_word) & mask;
    let bits_in_first_word = 64 - bit_in_word;
    if bits_per_value as usize > bits_in_first_word {
        let overflow_bits = bits_per_value as usize - bits_in_first_word;
        if word_idx + 1 < packed.len() {
            let low_mask = (1u64 << overflow_bits) - 1;
            val |= (packed[word_idx + 1] & low_mask) << bits_in_first_word;
        }
    }
    val
}

/// 从位打包数据中解包所有值
pub fn bitunpack(packed: &[u64], bits_per_value: u8, count: usize) -> Vec<u64> {
    if bits_per_value == 0 || count == 0 {
        return vec![0; count];
    }
    let bits_per_value = bits_per_value.min(64);

    let mask = safe_mask(bits_per_value);
    let mut result = Vec::with_capacity(count);

    for i in 0..count {
        let bit_offset = i * bits_per_value as usize;
        let word_idx = bit_offset / 64;
        let bit_in_word = bit_offset % 64;

        if word_idx >= packed.len() {
            result.push(0);
            continue;
        }

        let val = unpack_cross_word(packed, word_idx, bit_in_word, mask, bits_per_value);
        result.push(val);
    }

    result
}

/// 从位打包数据中解包单个值
///
/// 支持 O(1) 随机访问，用于在线模式按需解压。
pub(crate) fn bitunpack_one(packed: &[u64], bits_per_value: u8, index: usize) -> u64 {
    if bits_per_value == 0 || packed.is_empty() {
        return 0;
    }
    let bits_per_value = bits_per_value.min(64);

    let mask = safe_mask(bits_per_value);
    let bit_offset = index * bits_per_value as usize;
    let word_idx = bit_offset / 64;
    let bit_in_word = bit_offset % 64;

    if word_idx >= packed.len() {
        return 0;
    }

    unpack_cross_word(packed, word_idx, bit_in_word, mask, bits_per_value)
}

/// 从位打包数据中解包指定范围的值
pub(crate) fn bitunpack_range(
    packed: &[u64],
    bits_per_value: u8,
    start: usize,
    end: usize,
) -> Vec<u64> {
    // #31 FIX: end < start 时减法下溢 panic（debug）/ UB（release）
    if start >= end {
        return Vec::new();
    }
    if bits_per_value == 0 {
        return vec![0; end - start];
    }
    let bits_per_value = bits_per_value.min(64);
    (start..end)
        .map(|i| bitunpack_one(packed, bits_per_value, i))
        .collect()
}
