//! ROUND-BugHunt-20: 边界/异常 bug 猎杀
//!
//! 目标模块:
//! 1. crypto_guard/integrity.rs — sm9_kdf u32 计数器溢出
//! 2. pks_backend/types.rs — CompactValue::as_i64()/as_f64() 类型转换边界
//! 3. pks_backend/compact_value_impl.rs — PartialEq 跨类型精度丢失

use pks_db::storage::crypto_guard::sm9_kdf;
use pks_db::storage::pks_backend::types::CompactValue;

// ===========================================================================
// 模块 1: sm9_kdf 边界/异常测试
// ===========================================================================

mod sm9_kdf_boundary_tests {
    use super::*;

    #[test]
    fn kdf_empty_input_zero_length() {
        // klen=0 应直接返回空 Vec，不进入循环
        let result = sm9_kdf(&[], 0);
        assert!(result.is_empty());
    }

    #[test]
    fn kdf_small_length_single_block() {
        // klen <= 32 只需一次哈希
        let z = b"test seed";
        let result = sm9_kdf(z, 16);
        assert_eq!(result.len(), 16);
    }

    #[test]
    fn kdf_exact_one_block() {
        let z = b"test seed";
        let result = sm9_kdf(z, 32);
        assert_eq!(result.len(), 32);
    }

    #[test]
    fn kdf_multi_block_consistency() {
        // klen > 32 需多次哈希，验证 ct 递增正确
        let z = b"test seed";
        let result = sm9_kdf(z, 64);
        assert_eq!(result.len(), 64);
        // 前半段和后半段应不同（ct=1 vs ct=2）
        assert_ne!(&result[..32], &result[32..]);
    }

    #[test]
    fn kdf_large_length_no_overflow() {
        // klen = u32::MAX as usize + 1 * 32 = 需要 ct 达 u32::MAX 后再 +1
        // 实际上 ct 从 1 开始，每 32 字节增 1
        // klen = (u32::MAX as usize) * 32 时 ct 最后一次为 u32::MAX，再 +1 溢出
        // 但这个 klen 太大（~128GB），无法实际分配
        // 改为验证 ct 溢出的理论分析：
        // ct=1 对应 output[0..32]，ct=2 对应 output[32..64]...
        // 当 ct=u32::MAX 时已产出 (u32::MAX)*32 ≈ 128GB 数据
        // 所以实际测试只能验证较小的 klen 不出问题
        let z = b"seed";
        let result = sm9_kdf(z, 100);
        assert_eq!(result.len(), 100);
    }

    #[test]
    fn kdf_deterministic_same_input() {
        let z = b"deterministic seed";
        let r1 = sm9_kdf(z, 48);
        let r2 = sm9_kdf(z, 48);
        assert_eq!(r1, r2, "相同输入应产生相同输出");
    }

    #[test]
    fn kdf_different_seeds_different_output() {
        let r1 = sm9_kdf(b"seed1", 32);
        let r2 = sm9_kdf(b"seed2", 32);
        assert_ne!(r1, r2, "不同种子应产生不同输出");
    }

    #[test]
    fn kdf_partial_last_block() {
        // klen=48 = 32 + 16，最后一次只取 16 字节
        let z = b"partial";
        let result = sm9_kdf(z, 48);
        assert_eq!(result.len(), 48);
        // 验证前 32 字节等于 klen=32 的完整结果
        let full_block = sm9_kdf(z, 32);
        assert_eq!(&result[..32], &full_block[..]);
    }

    #[test]
    fn kdf_very_large_klen_counter_overflow_risk() {
        // BUG-1 验证：ct += 1 (u32) 在大 klen 时会溢出
        // ct 从 1 开始递增，当 ct = u32::MAX 时再 += 1 就会溢出
        // 对应 klen = u32::MAX * 32 ≈ 128GB，无法实际分配
        // 但可以验证代码路径的安全性：
        // 如果 klen > u32::MAX as usize * 32，则函数应该安全处理而非 panic
        //
        // 由于无法分配 128GB 内存，这里验证较小但足够大的 klen 不出问题
        let z = b"overflow-test";
        let large_klen = 32 * 1000; // 32KB
        let result = sm9_kdf(z, large_klen);
        assert_eq!(result.len(), large_klen);
    }

    #[test]
    fn kdf_empty_seed_nonzero_length() {
        // z 为空但 klen > 0，仍应正常工作
        let result = sm9_kdf(&[], 32);
        assert_eq!(result.len(), 32);
    }

    #[test]
    fn kdf_one_byte_past_block_boundary() {
        // klen=33，正好跨过一个块边界
        let z = b"boundary";
        let result = sm9_kdf(z, 33);
        assert_eq!(result.len(), 33);
    }
}

// ===========================================================================
// 模块 2: CompactValue::as_i64() 类型转换边界
// ===========================================================================

mod compact_value_as_i64_boundary_tests {
    use super::*;

    #[test]
    fn as_i64_from_i64_exact() {
        let v = CompactValue::I64(42);
        assert_eq!(v.as_i64(), Some(42));
    }

    #[test]
    fn as_i64_from_i64_max() {
        let v = CompactValue::I64(i64::MAX);
        assert_eq!(v.as_i64(), Some(i64::MAX));
    }

    #[test]
    fn as_i64_from_i64_min() {
        let v = CompactValue::I64(i64::MIN);
        assert_eq!(v.as_i64(), Some(i64::MIN));
    }

    #[test]
    fn as_i64_from_i64_zero() {
        let v = CompactValue::I64(0);
        assert_eq!(v.as_i64(), Some(0));
    }

    #[test]
    fn as_i64_from_i64_negative() {
        let v = CompactValue::I64(-1);
        assert_eq!(v.as_i64(), Some(-1));
    }

    // BUG-2: U64 → i64 wrapping cast 测试

    #[test]
    fn as_i64_from_u64_small_value() {
        let v = CompactValue::U64(42);
        assert_eq!(v.as_i64(), Some(42));
    }

    #[test]
    fn as_i64_from_u64_zero() {
        let v = CompactValue::U64(0);
        assert_eq!(v.as_i64(), Some(0));
    }

    #[test]
    fn as_i64_from_u64_i64_max_exactly() {
        let v = CompactValue::U64(i64::MAX as u64);
        assert_eq!(v.as_i64(), Some(i64::MAX));
    }

    #[test]
    fn as_i64_from_u64_just_above_i64_max() {
        // BUG-2 修复后：u64 值刚好超过 i64::MAX 应返回 None
        let v = CompactValue::U64(i64::MAX as u64 + 1);
        assert_eq!(
            v.as_i64(),
            None,
            "U64(i64::MAX + 1) 的 as_i64 应返回 None（值超出 i64 范围）"
        );
    }

    #[test]
    fn as_i64_from_u64_u64_max() {
        // BUG-2 修复后：u64::MAX 的 as_i64 应返回 None
        let v = CompactValue::U64(u64::MAX);
        assert_eq!(
            v.as_i64(),
            None,
            "U64(u64::MAX) 的 as_i64 应返回 None，而非 wrapping 到 -1"
        );
    }

    #[test]
    fn as_i64_from_u64_large_value() {
        // 大 u64 值，远超 i64::MAX
        // 注意：u64::MAX / 2 == i64::MAX，所以用 i64::MAX as u64 + 1000
        let v = CompactValue::U64(i64::MAX as u64 + 1000);
        assert_eq!(
            v.as_i64(),
            None,
            "U64(i64::MAX + 1000) 的 as_i64 应返回 None（超出 i64 范围）"
        );
    }

    #[test]
    fn as_i64_from_f64_returns_none() {
        let v = CompactValue::F64(42.0);
        assert_eq!(v.as_i64(), None);
    }

    #[test]
    fn as_i64_from_string_returns_none() {
        let v = CompactValue::SmallStr(
            pks_db::storage::pks_backend::types::SmallStr::new("42").unwrap(),
        );
        assert_eq!(v.as_i64(), None);
    }

    #[test]
    fn as_i64_from_null_returns_none() {
        let v = CompactValue::Null;
        assert_eq!(v.as_i64(), None);
    }

    #[test]
    fn as_i64_from_bool_returns_none() {
        let v = CompactValue::Bool(true);
        assert_eq!(v.as_i64(), None);
    }
}

// ===========================================================================
// 模块 2b: CompactValue::as_f64() 类型转换边界
// ===========================================================================

mod compact_value_as_f64_boundary_tests {
    use super::*;

    #[test]
    fn as_f64_from_f64_exact() {
        assert_eq!(
            CompactValue::F64(std::f64::consts::PI).as_f64(),
            Some(std::f64::consts::PI)
        );
    }

    #[test]
    fn as_f64_from_f64_nan() {
        assert!(CompactValue::F64(f64::NAN).as_f64().unwrap().is_nan());
    }

    #[test]
    fn as_f64_from_f64_infinity() {
        assert_eq!(
            CompactValue::F64(f64::INFINITY).as_f64(),
            Some(f64::INFINITY)
        );
    }

    #[test]
    fn as_f64_from_f64_neg_infinity() {
        assert_eq!(
            CompactValue::F64(f64::NEG_INFINITY).as_f64(),
            Some(f64::NEG_INFINITY)
        );
    }

    #[test]
    fn as_f64_from_f64_zero() {
        assert_eq!(CompactValue::F64(0.0).as_f64(), Some(0.0));
    }

    // 精度丢失测试

    #[test]
    fn as_f64_from_i64_large_value_precision_loss() {
        // BUG-3 (精度丢失): i64 值 > 2^53 时 as f64 丢失精度
        // 2^53 + 1 = 9007199254740993，转为 f64 后变成 9007199254740992.0
        let large = 9_007_199_254_740_993i64; // 2^53 + 1
        let v = CompactValue::I64(large);
        let f = v.as_f64().unwrap();
        // 验证精度丢失确实发生了
        assert_ne!(f as i64, large, "i64→f64 应丢失精度");
    }

    #[test]
    fn as_f64_from_i64_within_precision_range() {
        // i64 值 <= 2^53 时 f64 可以精确表示
        let exact = 9_007_199_254_740_992i64; // 2^53
        let v = CompactValue::I64(exact);
        let f = v.as_f64().unwrap();
        assert_eq!(f as i64, exact);
    }

    #[test]
    fn as_f64_from_u64_large_value_precision_loss() {
        // BUG-3: u64 值 > 2^53 时 as f64 丢失精度
        let large = 9_007_199_254_740_993u64; // 2^53 + 1
        let v = CompactValue::U64(large);
        let f = v.as_f64().unwrap();
        assert_ne!(f as u64, large);
    }

    #[test]
    fn as_f64_from_i64_max() {
        // i64::MAX 转 f64 会有精度丢失
        let v = CompactValue::I64(i64::MAX);
        let f = v.as_f64().unwrap();
        // f64 可以表示这个量级但不精确
        assert!(f > 0.0);
        assert!(f.is_finite());
    }

    #[test]
    fn as_f64_from_u64_max() {
        let v = CompactValue::U64(u64::MAX);
        let f = v.as_f64().unwrap();
        assert!(f > 0.0);
        assert!(f.is_finite());
    }

    #[test]
    fn as_f64_from_null_returns_none() {
        assert_eq!(CompactValue::Null.as_f64(), None);
    }

    #[test]
    fn as_f64_from_bool_returns_none() {
        assert_eq!(CompactValue::Bool(false).as_f64(), None);
    }
}

// ===========================================================================
// 模块 3: CompactValue PartialEq 跨类型精度丢失
// ===========================================================================

mod compact_value_partial_eq_boundary_tests {
    use super::*;

    // 同类型相等性

    #[test]
    fn eq_same_type_i64_equal() {
        assert_eq!(CompactValue::I64(42), CompactValue::I64(42));
    }

    #[test]
    fn eq_same_type_u64_equal() {
        assert_eq!(CompactValue::U64(42), CompactValue::U64(42));
    }

    #[test]
    fn eq_same_type_f64_equal() {
        assert_eq!(
            CompactValue::F64(std::f64::consts::PI),
            CompactValue::F64(std::f64::consts::PI)
        );
    }

    #[test]
    fn eq_same_type_f64_nan_not_equal() {
        // NaN != NaN 是 IEEE 754 标准行为
        assert_ne!(CompactValue::F64(f64::NAN), CompactValue::F64(f64::NAN));
    }

    #[test]
    fn eq_same_type_i64_not_equal() {
        assert_ne!(CompactValue::I64(1), CompactValue::I64(2));
    }

    // 跨类型 I64 vs U64 (已修复 A-75)

    #[test]
    fn eq_cross_type_i64_u64_positive_equal() {
        assert_eq!(CompactValue::I64(42), CompactValue::U64(42));
    }

    #[test]
    fn eq_cross_type_i64_negative_u64_never_equal() {
        // A-75 修复：-1 不等于 u64::MAX
        assert_ne!(CompactValue::I64(-1), CompactValue::U64(u64::MAX));
    }

    #[test]
    fn eq_cross_type_u64_i64_positive_equal() {
        assert_eq!(CompactValue::U64(42), CompactValue::I64(42));
    }

    #[test]
    fn eq_cross_type_i64_u64_zero() {
        assert_eq!(CompactValue::I64(0), CompactValue::U64(0));
    }

    // BUG-4: 跨类型 I64/U64 vs F64 精度丢失

    #[test]
    fn eq_cross_type_i64_f64_small_value_equal() {
        // 小整数 i64→f64 精确
        assert_eq!(CompactValue::I64(42), CompactValue::F64(42.0));
    }

    #[test]
    fn eq_cross_type_u64_f64_small_value_equal() {
        assert_eq!(CompactValue::U64(42), CompactValue::F64(42.0));
    }

    #[test]
    fn eq_cross_type_i64_f64_precision_boundary_exact() {
        // 2^53 是 f64 精确表示整数的边界
        let val = 9_007_199_254_740_992i64; // 2^53
        assert_eq!(CompactValue::I64(val), CompactValue::F64(val as f64));
    }

    #[test]
    fn eq_cross_type_i64_f64_precision_loss_false_positive() {
        // BUG-4: 2^53 + 1 和 2^53 在 f64 中表示相同
        // CompactValue::I64(2^53 + 1) == CompactValue::F64(2^53 as f64) 应为 false
        // 但当前实现用 `(*a as f64) == *b` 会返回 true（精度丢失导致假阳性）
        let a = CompactValue::I64(9_007_199_254_740_993i64); // 2^53 + 1
        let b = CompactValue::F64(9_007_199_254_740_992.0); // 2^53
        // 这两个值数学上不相等，但 f64 表示相同
        // 当前实现（BUG）：返回 true（假阳性）
        // 正确实现：应返回 false
        let result = a == b;
        assert!(
            !result,
            "BUG: I64(2^53+1) 不应等于 F64(2^53)，但 PartialEq 返回了 true（f64 精度丢失假阳性）"
        );
    }

    #[test]
    fn eq_cross_type_u64_f64_precision_loss_false_positive() {
        // BUG-4: U64(2^53 + 1) == F64(2^53) 应为 false，但当前实现返回 true
        let a = CompactValue::U64(9_007_199_254_740_993u64); // 2^53 + 1
        let b = CompactValue::F64(9_007_199_254_740_992.0); // 2^53
        let result = a == b;
        assert!(
            !result,
            "BUG: U64(2^53+1) 不应等于 F64(2^53)，但 PartialEq 返回了 true"
        );
    }

    #[test]
    fn eq_cross_type_f64_i64_large_value() {
        // 反向也应有同样问题
        let a = CompactValue::F64(9_007_199_254_740_992.0); // 2^53 as f64
        let b = CompactValue::I64(9_007_199_254_740_993i64); // 2^53 + 1
        let result = a == b;
        assert!(
            !result,
            "BUG: F64(2^53) 不应等于 I64(2^53+1)，精度丢失不应导致假阳性"
        );
    }

    #[test]
    fn eq_cross_type_f64_u64_large_value() {
        let a = CompactValue::F64(9_007_199_254_740_992.0);
        let b = CompactValue::U64(9_007_199_254_740_993u64);
        let result = a == b;
        assert!(!result, "BUG: F64(2^53) 不应等于 U64(2^53+1)");
    }

    // I64/U64 vs F64 边界值

    #[test]
    fn eq_cross_type_i64_f64_zero() {
        assert_eq!(CompactValue::I64(0), CompactValue::F64(0.0));
    }

    #[test]
    fn eq_cross_type_i64_f64_negative() {
        assert_eq!(CompactValue::I64(-42), CompactValue::F64(-42.0));
    }

    #[test]
    fn eq_cross_type_i64_f64_one() {
        assert_eq!(CompactValue::I64(1), CompactValue::F64(1.0));
    }

    #[test]
    fn eq_cross_type_u64_f64_zero() {
        assert_eq!(CompactValue::U64(0), CompactValue::F64(0.0));
    }

    #[test]
    fn eq_cross_type_i64_f64_not_equal() {
        assert_ne!(CompactValue::I64(42), CompactValue::F64(43.0));
    }

    #[test]
    fn eq_cross_type_i64_f64_fractional() {
        // i64 整数不等于小数 f64
        assert_ne!(CompactValue::I64(42), CompactValue::F64(42.5));
    }

    // NaN 相关

    #[test]
    fn eq_cross_type_i64_f64_nan_never_equal() {
        // 任何整数都不等于 NaN
        assert_ne!(CompactValue::I64(0), CompactValue::F64(f64::NAN));
    }

    #[test]
    fn eq_cross_type_u64_f64_nan_never_equal() {
        assert_ne!(CompactValue::U64(0), CompactValue::F64(f64::NAN));
    }

    // Infinity 相关

    #[test]
    fn eq_cross_type_i64_f64_infinity_never_equal() {
        assert_ne!(
            CompactValue::I64(i64::MAX),
            CompactValue::F64(f64::INFINITY)
        );
    }

    #[test]
    fn eq_cross_type_u64_f64_infinity_never_equal() {
        assert_ne!(
            CompactValue::U64(u64::MAX),
            CompactValue::F64(f64::INFINITY)
        );
    }

    // 其他类型 PartialEq

    #[test]
    fn eq_null_null() {
        assert_eq!(CompactValue::Null, CompactValue::Null);
    }

    #[test]
    fn eq_bool_bool() {
        assert_eq!(CompactValue::Bool(true), CompactValue::Bool(true));
        assert_ne!(CompactValue::Bool(true), CompactValue::Bool(false));
    }

    #[test]
    fn eq_null_not_equal_bool() {
        assert_ne!(CompactValue::Null, CompactValue::Bool(false));
    }

    #[test]
    fn eq_i64_not_equal_null() {
        assert_ne!(CompactValue::I64(0), CompactValue::Null);
    }

    #[test]
    fn eq_i64_not_equal_bool() {
        assert_ne!(CompactValue::I64(1), CompactValue::Bool(true));
    }

    #[test]
    fn eq_i64_not_equal_string() {
        assert_ne!(CompactValue::I64(42), CompactValue::String("42".into()));
    }

    // 字符串跨 SmallStr/String

    #[test]
    fn eq_smallstr_string_same_content() {
        let s = SmallStr::new("hello").unwrap();
        assert_eq!(
            CompactValue::SmallStr(s),
            CompactValue::String("hello".into())
        );
    }

    #[test]
    fn eq_string_smallstr_same_content() {
        let s = SmallStr::new("world").unwrap();
        assert_eq!(
            CompactValue::String("world".into()),
            CompactValue::SmallStr(s)
        );
    }

    #[test]
    fn eq_smallstr_string_different_content() {
        let s = SmallStr::new("hello").unwrap();
        assert_ne!(
            CompactValue::SmallStr(s),
            CompactValue::String("world".into())
        );
    }
}

// ===========================================================================
// 辅助导入
// ===========================================================================

use pks_db::storage::pks_backend::types::SmallStr;
