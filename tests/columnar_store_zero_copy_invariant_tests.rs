//! columnar_store::zero_copy 模块 proptest 不变量测试（铁律 16/17）
//!
//! 不变量：
//! - as_i64_slice 与 is_homogeneous_i64 一致：同质时 Some，否则 None
//! - extract_*_slice 同质时值与原始精确匹配且长度守恒
//! - extract_str_refs 长度恒等于行数
//! - 空列同质性恒为 true

use pks_db::storage::columnar_store::block::ColumnBlock;
use pks_db::storage::columnar_store::types::ColumnValue;
use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
use proptest::prelude::*;

/// 任意 ColumnValue 生成器
fn arb_column_value() -> impl Strategy<Value = ColumnValue> {
    prop_oneof![
        any::<i64>().prop_map(ColumnValue::I64),
        any::<f64>().prop_map(ColumnValue::F64),
        any::<String>().prop_map(ColumnValue::Str),
        any::<bool>().prop_map(ColumnValue::Bool),
        Just(ColumnValue::Null),
    ]
}

fn block_from(values: Vec<ColumnValue>) -> ColumnBlock {
    let mut b = ColumnBlock::new();
    for v in values {
        b.push(v);
    }
    // 零拷贝访问器只对定型（Finalized）块有效：pending → TypedColumn
    b.finalize();
    b
}

proptest! {
    /// as_i64_slice 与 is_homogeneous_i64 严格一致
    #[test]
    fn as_i64_slice_consistency_with_homogeneous(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values.clone());
        let slice = block.as_i64_slice();
        let hom = block.is_homogeneous_i64();
        if hom {
            prop_assert!(slice.is_some(), "同质时必须返回 Some");
        } else {
            prop_assert!(slice.is_none(), "非同质时必须返回 None");
        }
    }

    /// as_i64_slice 同质时值与原始 Int64 精确匹配且长度守恒
    #[test]
    fn as_i64_slice_preserves_values_when_homogeneous(values in proptest::collection::vec(any::<i64>(), 0..50)) {
        let block = block_from(values.iter().map(|v| ColumnValue::I64(*v)).collect());
        let slice = block.as_i64_slice().expect("全 Int64 必须返回 Some");
        prop_assert_eq!(slice, values, "提取值必须与原始精确一致");
    }

    /// as_f64_slice 与 is_homogeneous_f64 严格一致
    #[test]
    fn as_f64_slice_consistency_with_homogeneous(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values);
        let slice = block.as_f64_slice();
        let hom = block.is_homogeneous_f64();
        if hom {
            prop_assert!(slice.is_some());
        } else {
            prop_assert!(slice.is_none());
        }
    }

    /// as_bool_slice 同质时值与原始精确匹配
    ///
    /// 契约对齐：空输入定型为 I64 占位列 → bool 视角非同质 → None（合法），
    /// 故空输入跳过（空块语义由 zerocopy_empty_block 单测覆盖）。
    #[test]
    fn as_bool_slice_preserves_values_when_homogeneous(values in proptest::collection::vec(any::<bool>(), 1..50)) {
        let block = block_from(values.iter().map(|v| ColumnValue::Bool(*v)).collect());
        let slice = block.as_bool_slice().expect("全 Bool 必须返回 Some");
        prop_assert_eq!(slice, values);
    }

    /// extract_str_refs 长度恒等于行数
    #[test]
    fn extract_str_refs_length_equals_row_count(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values);
        let refs = block.extract_str_refs();
        prop_assert_eq!(refs.len(), block.row_count, "str refs 长度必须等于行数");
    }

    /// extract_str_refs 位置对应：非数字 Str 值必须原样保真（Some(s)）
    ///
    /// 契约对齐（保底不丢数据）：归一化会把数值字符串抬到 I64/F64 列、
    /// Bool 等标量 stringify 进 Str 列——这些路径的 Some/None 不受本不变量
    /// 约束；唯一强保证是非数字 Str 的位置原样保真。
    #[test]
    fn extract_str_refs_some_only_from_string(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values.clone());
        let refs = block.extract_str_refs();
        prop_assert_eq!(refs.len(), values.len());
        for (i, r) in refs.iter().enumerate() {
            if let ColumnValue::Str(s) = &values[i] {
                if s.parse::<i64>().is_err() && s.parse::<f64>().is_err() {
                    prop_assert_eq!(*r, Some(s.as_str()), "非数字 Str 必须原样保真");
                }
            }
        }
    }
}
