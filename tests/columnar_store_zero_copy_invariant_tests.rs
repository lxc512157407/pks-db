//! columnar_store::zero_copy 模块 proptest 不变量测试（铁律 16/17）
//!
//! 不变量：
//! - extract_i64_slice 与 is_homogeneous_i64 一致：同质时 Some，否则 None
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
        any::<i64>().prop_map(ColumnValue::Int64),
        any::<f64>().prop_map(ColumnValue::Float64),
        any::<String>().prop_map(ColumnValue::String),
        any::<bool>().prop_map(ColumnValue::Bool),
        Just(ColumnValue::Null),
    ]
}

fn block_from(values: Vec<ColumnValue>) -> ColumnBlock {
    let mut b = ColumnBlock::new();
    for v in values {
        b.push(v);
    }
    b
}

proptest! {
    /// extract_i64_slice 与 is_homogeneous_i64 严格一致
    #[test]
    fn extract_i64_slice_consistency_with_homogeneous(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values.clone());
        let slice = block.extract_i64_slice();
        let hom = block.is_homogeneous_i64();
        if hom {
            prop_assert!(slice.is_some(), "同质时必须返回 Some");
        } else {
            prop_assert!(slice.is_none(), "非同质时必须返回 None");
        }
    }

    /// extract_i64_slice 同质时值与原始 Int64 精确匹配且长度守恒
    #[test]
    fn extract_i64_slice_preserves_values_when_homogeneous(values in proptest::collection::vec(any::<i64>(), 0..50)) {
        let block = block_from(values.iter().map(|v| ColumnValue::Int64(*v)).collect());
        let slice = block.extract_i64_slice().expect("全 Int64 必须返回 Some");
        prop_assert_eq!(slice, values, "提取值必须与原始精确一致");
    }

    /// extract_f64_slice 与 is_homogeneous_f64 严格一致
    #[test]
    fn extract_f64_slice_consistency_with_homogeneous(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values);
        let slice = block.extract_f64_slice();
        let hom = block.is_homogeneous_f64();
        if hom {
            prop_assert!(slice.is_some());
        } else {
            prop_assert!(slice.is_none());
        }
    }

    /// extract_bool_slice 同质时值与原始精确匹配
    #[test]
    fn extract_bool_slice_preserves_values_when_homogeneous(values in proptest::collection::vec(any::<bool>(), 0..50)) {
        let block = block_from(values.iter().map(|v| ColumnValue::Bool(*v)).collect());
        let slice = block.extract_bool_slice().expect("全 Bool 必须返回 Some");
        prop_assert_eq!(slice, values);
    }

    /// extract_str_refs 长度恒等于行数
    #[test]
    fn extract_str_refs_length_equals_row_count(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values);
        let refs = block.extract_str_refs();
        prop_assert_eq!(refs.len(), block.row_count, "str refs 长度必须等于行数");
    }

    /// extract_str_refs 的 Some 值仅来自 String 变体（位置对应）
    #[test]
    fn extract_str_refs_some_only_from_string(values in proptest::collection::vec(arb_column_value(), 0..50)) {
        let block = block_from(values.clone());
        let refs = block.extract_str_refs();
        for (i, r) in refs.iter().enumerate() {
            match &values[i] {
                ColumnValue::String(s) => prop_assert_eq!(*r, Some(s.as_str())),
                _ => prop_assert!(r.is_none(), "非 String 变体必须映射为 None"),
            }
        }
    }
}
