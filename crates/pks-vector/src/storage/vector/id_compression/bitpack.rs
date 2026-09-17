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

// ────────────────── 覆盖测试（bitpack_boundary_tests.rs 已盖 1/63/64 位往返）──────────────────

#[cfg(test)]
mod bitpack_cross_word_tests {
    use super::*;

    /// 7-bit 值跨 word 边界：63 个值 = 441 bit 跨 7 words，随机访问与全解包一致
    #[test]
    fn seven_bit_cross_word_roundtrip() {
        let values: Vec<u64> = (0..63u64).map(|i| (i * 37 + 5) % 128).collect(); // 全部 < 2^7
        let packed = bitpack(&values, 7);
        assert_eq!(packed.len(), 441usize.div_ceil(64));

        // 全解包往返
        assert_eq!(bitunpack(&packed, 7, values.len()), values);
        // O(1) 随机访问逐点一致（含恰落在 word 边界的索引 9 = 63bit 处）
        for i in [0usize, 1, 9, 18, 31, 62] {
            assert_eq!(bitunpack_one(&packed, 7, i), values[i], "index {i}");
        }
        // 范围解包 == 全解包切片
        assert_eq!(bitunpack_range(&packed, 7, 5, 20), values[5..20].to_vec());
    }

    /// 超掩码截断：高于 bits_per_value 的位被静默丢弃（打包契约）
    #[test]
    fn pack_truncates_high_bits() {
        let packed = bitpack(&[0xFFFF_FFFF_FFFF_FFFF], 4);
        assert_eq!(bitunpack_one(&packed, 4, 0), 0xF, "高位截断保留低 4 位");
    }

    /// bitunpack 越读守卫：word_idx 超界补 0（不 panic）
    #[test]
    fn unpack_out_of_bounds_guards() {
        let packed = bitpack(&[1u64, 2, 3], 8);
        let over = bitunpack(&packed, 8, 10);
        assert_eq!(&over[..3], &[1, 2, 3]);
        assert!(over[3..].iter().all(|&v| v == 0), "越界补 0");
        assert_eq!(bitunpack_one(&packed, 8, 999), 0, "随机访问越界 → 0");
        let ranged = bitunpack_range(&packed, 8, 0, 500);
        assert_eq!(&ranged[..3], &[1, 2, 3], "范围内原值");
        assert!(ranged[3..].iter().all(|&v| v == 0), "范围越界段补 0");
    }

    /// #31 FIX 回归：start >= end 返回空（减法下溢不 panic）
    #[test]
    fn range_reverse_returns_empty() {
        assert!(bitunpack_range(&[1u64, 2], 8, 5, 2).is_empty(), "start > end");
        assert!(bitunpack_range(&[1u64, 2], 8, 3, 3).is_empty(), "start == end");
    }

    /// bits=64 满宽值往返（safe_mask ≥64 特判路径）
    #[test]
    fn full_width_64_bits_roundtrip() {
        let values = [u64::MAX, 0, 0x1234_5678_9ABC_DEF0];
        let packed = bitpack(&values, 64);
        assert_eq!(packed.len(), 3);
        assert_eq!(bitunpack(&packed, 64, 3), values);
        assert_eq!(bitunpack_one(&packed, 64, 2), 0x1234_5678_9ABC_DEF0);
    }

    /// bits=0 / 空输入 → 空
    #[test]
    fn zero_bits_and_empty_guard() {
        assert!(bitpack(&[1, 2], 0).is_empty());
        assert!(bitpack(&[], 8).is_empty());
        assert_eq!(bitunpack(&[1u64], 0, 3), vec![0; 3]);
        assert_eq!(bitunpack_one(&[], 8, 0), 0);
    }
}
