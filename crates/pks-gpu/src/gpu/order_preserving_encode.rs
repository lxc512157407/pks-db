//! f64 → u64 保序编码
//!
//! 将 f64 映射到 u64，使得无符号 u64 比较等价于有符号 f64 比较。
//! GPU shader 做 uint 比较（无符号），CPU 端做保序编码后上传。
//!
//! 编码规则（标准 IEEE 754 技巧）：
//! - 正数（符号位=0）：翻转符号位 → 映射到 [2^63, 2^64-1]
//! - 负数（符号位=1）：翻转所有位 → 映射到 [0, 2^63-1]
//!
//! 这样映射后 u64 的自然序 == f64 的升序。
//!
//! 注意：与根包 binary_codec::simd（crate::storage::binary_codec::simd，留在 pks-db）
//! 的批量解码编码不同——
//! 那里是 XOR 0x8000...（仅翻转符号位），用于编解码往返；
//! 这里是完整的保序编码（负数翻转所有位），用于 GPU 比较语义正确性。

/// f64 → u64 保序编码
#[inline]
pub fn encode_f64_ordered(f: f64) -> u64 {
    let bits = f.to_bits();
    if (bits >> 63) != 0 {
        // 负数：翻转所有位
        !bits
    } else {
        // 正数：翻转符号位
        bits ^ (1u64 << 63)
    }
}

/// i64 → u64 保序编码（先转 f64，再保序编码）
///
/// 注意：i64 → f64 在 |v| > 2^53 时会丢精度。
/// 这与 CPU 路径 [filter_value_to_f64](super::executor_helpers::filter_value_to_f64) 行为一致，
/// 保证 GPU/CPU 结果一致。
///
/// 迁移时即无消费者（2026-08 HEAD 核验零引用；活副本在根包 binary_codec），
/// 保留以维持本模块编码函数族完整。
#[inline]
#[allow(dead_code)]
pub fn encode_i64_ordered(v: i64) -> u64 {
    encode_f64_ordered(v as f64)
}

/// u64 拆分为 (lo32, hi32)，用于上传 GPU buffer（两个 uint）
#[inline]
#[allow(dead_code)] // GPU filter 上传路径预留（shader 接线中）
pub fn split_u64(v: u64) -> (u32, u32) {
    (v as u32, (v >> 32) as u32)
}

/// FilterOp → op code（与 shader 常量对齐）
///
/// Eq=0, Ne=1, Gt=2, Ge=3, Lt=4, Le=5
/// Range/In 不支持（返回 None，由 CPU 回退处理）
#[allow(dead_code)] // GPU filter 下推编码预留（shader 接线中）
pub fn filter_op_to_code(op: &super::types::FilterOp) -> Option<u32> {
    use super::types::FilterOp;
    match op {
        FilterOp::Eq(_) => Some(0),
        FilterOp::Ne(_) => Some(1),
        FilterOp::Gt(_) => Some(2),
        FilterOp::Ge(_) => Some(3),
        FilterOp::Lt(_) => Some(4),
        FilterOp::Le(_) => Some(5),
        FilterOp::Range(_, _) | FilterOp::In(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_order() {
        let values: [f64; 6] = [-100.0, -1.0, -0.0, 0.0, 1.0, 100.0];
        let encoded: Vec<u64> = values.iter().map(|&f| encode_f64_ordered(f)).collect();
        // 编码后应单调递增
        for i in 1..encoded.len() {
            assert!(
                encoded[i - 1] < encoded[i],
                "Order violated: {} < {} should hold",
                values[i - 1],
                values[i]
            );
        }
    }

    #[test]
    fn eq_encodes_equal() {
        assert_eq!(encode_f64_ordered(42.0), encode_f64_ordered(42.0));
    }

    #[test]
    fn split_roundtrip() {
        let v = encode_f64_ordered(12345.678);
        let (lo, hi) = split_u64(v);
        assert_eq!(lo as u64 | ((hi as u64) << 32), v);
    }

    #[test]
    fn op_codes() {
        use super::super::types::{FilterOp, FilterValue};
        let v = FilterValue::Int(0);
        assert_eq!(filter_op_to_code(&FilterOp::Eq(v.clone())), Some(0));
        assert_eq!(filter_op_to_code(&FilterOp::Ne(v.clone())), Some(1));
        assert_eq!(filter_op_to_code(&FilterOp::Gt(v.clone())), Some(2));
        assert_eq!(filter_op_to_code(&FilterOp::Ge(v.clone())), Some(3));
        assert_eq!(filter_op_to_code(&FilterOp::Lt(v.clone())), Some(4));
        assert_eq!(filter_op_to_code(&FilterOp::Le(v.clone())), Some(5));
        assert_eq!(filter_op_to_code(&FilterOp::Range(v.clone(), v)), None);
        assert_eq!(filter_op_to_code(&FilterOp::In(vec![])), None);
    }
}
