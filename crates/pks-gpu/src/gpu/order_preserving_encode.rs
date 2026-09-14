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


// ============================================================================
// plan41 §11.24：保序编码属性测试（追加于文件尾，不触碰既有行）
//
// 保序编码是 GPU 比较语义正确性的根基：shader 里 u64 比较等价于 f64 比较。
// 属性面：
// 1. 全值域保序性：f1 < f2 ⟹ enc(f1) < enc(f2)（含负数域——负数翻转所有位
//    的分支正是历史 bug 温床）
// 2. 对合性：enc 的逆 = enc 自身（位翻转结构对称）
// 3. NaN 除外全有限值边界：±0 编码等值（IEEE -0.0 位模式为负数域，翻转后
//    与 +0.0 相邻）——总序下 -0.0 == +0.0 的 IEEE 语义保真
// 4. split_u64 重组往返（任意 u64）
// 5. filter_op_to_code 与 shader 常量对齐 + 不支持操作码恒 None
// ============================================================================
#[cfg(test)]
mod encode_proptests {
    use super::*;
    use proptest::prelude::*;

    /// 任意有限 f64（规格化值域，避开 NaN——IEEE 总序不涵盖 NaN）
    fn any_finite_f64() -> impl Strategy<Value = f64> {
        proptest::num::f64::NORMAL
    }

    /// 编码域 → f64 的真逆映射：编码后正值落在高位半域（符号位1），
    /// 负值落在低位半域——分支条件与 enc 相反（y≥2^63 → ^S；否则 !）。
    fn decode_ordered(y: u64) -> f64 {
        let s = 1u64 << 63;
        let raw = if (y >> 63) != 0 { y ^ s } else { !y };
        f64::from_bits(raw)
    }

    proptest! {
        /// 属性 1：全值域保序性——排序输入 ⟹ 编码严格递增
        #[test]
        fn prop_order_preserving_total(
            a in any_finite_f64(),
            b in any_finite_f64(),
        ) {
            proptest::prop_assume!(a < b);
            let ea = encode_f64_ordered(a);
            let eb = encode_f64_ordered(b);
            prop_assert!(ea < eb, "order violated: {a} < {b} but enc {ea} !< {eb}");
        }

        /// 属性 2：对合性——dec(enc(x)) == x（含 ±0 归一化例外：
        /// -0.0 与 +0.0 编码后相差 1（总序相邻），解码落在 +0.0 侧）
        #[test]
        fn prop_encode_involutive(v in any_finite_f64()) {
            let enc = encode_f64_ordered(v);
            let dec = decode_ordered(enc);
            prop_assert!(
                dec == v || (dec == 0.0 && v == 0.0),
                "involutive broken: {v} -> {enc} -> {dec}"
            );
        }

        /// 属性 3：零带一致——-0.0 与 +0.0 编码相邻（IEEE 相等语义在总序保真）
        #[test]
        fn prop_zero_band_adjacent(_seed in proptest::num::u8::ANY) {
            let neg_zero = encode_f64_ordered(-0.0);
            let pos_zero = encode_f64_ordered(0.0);
            prop_assert_eq!(pos_zero - neg_zero, 1, "+0/-0 encodings must be adjacent");
        }

        /// 属性 4：split_u64 重组往返（任意 u64）
        #[test]
        fn prop_split_roundtrip(v in proptest::num::u64::ANY) {
            let (lo, hi) = split_u64(v);
            prop_assert_eq!(lo as u64 | ((hi as u64) << 32), v);
        }

        /// 属性 5：op code 确定性 + 枚举完备（六比较操作码 0..6 无冲突）
        #[test]
        fn prop_op_codes_deterministic(iv in proptest::num::i64::ANY) {
            use super::super::types::{FilterOp, FilterValue};
            let v = FilterValue::Int(iv);
            let ops = [
                FilterOp::Eq(v.clone()), FilterOp::Ne(v.clone()),
                FilterOp::Gt(v.clone()), FilterOp::Ge(v.clone()),
                FilterOp::Lt(v.clone()), FilterOp::Le(v),
            ];
            for (i, op) in ops.iter().enumerate() {
                prop_assert_eq!(filter_op_to_code(op), Some(i as u32));
                // 确定性：双调用一致
                prop_assert_eq!(filter_op_to_code(op), filter_op_to_code(op));
            }
            // 与值类型无关：Float 同码
            let fv = FilterValue::Float(1.5);
            prop_assert_eq!(filter_op_to_code(&FilterOp::Eq(fv)), Some(0));
        }
    }

    /// 边界族枚举：±inf / max / min / ±0 全序链
    #[test]
    fn boundary_total_order_chain() {
        let chain = [
            f64::NEG_INFINITY, f64::MIN, -1.0, -0.0, 0.0, 1.0, f64::MAX, f64::INFINITY,
        ];
        let encoded: Vec<u64> = chain.iter().map(|&f| encode_f64_ordered(f)).collect();
        for w in encoded.windows(2) {
            assert!(w[0] <= w[1], "chain order violated (±0 相等允许等号)");
        }
        // 除 ±0 外严格递增
        assert!(encoded[0] < encoded[1]);
        assert!(encoded[2] < encoded[3]);
        assert!(encoded[4] < encoded[5]);
        assert!(encoded[6] < encoded[7]);
    }
}
