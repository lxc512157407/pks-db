//! ZeroCopy 列访问集成测试（从 src/storage/columnar_store/zero_copy.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - 同质 Int64/Float64/Bool 列批量提取
//! - 异构列返回 None
//! - Null 值导致非同质
//! - 字符串引用提取保留 None 信息

use pks_db::storage::columnar_store::block::ColumnBlock;
use pks_db::storage::columnar_store::types::ColumnValue;
use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;

/// 同质 Int64 列应按顺序提取为 Vec<i64>
#[test]
fn zero_copy_homogeneous_i64_extracts_cleanly() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(10));
    block.push(ColumnValue::Int64(20));
    block.push(ColumnValue::Int64(30));
    let slice = block.extract_i64_slice().expect("应成功提取");
    assert_eq!(slice, vec![10, 20, 30]);
}

/// 异构列（Int64 与 Float64 混合）应返回 None
#[test]
fn zero_copy_heterogeneous_returns_none() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(10));
    block.push(ColumnValue::Float64(1.5));
    assert!(block.extract_i64_slice().is_none());
}

/// 含 Null 的 Int64 列不再是同质，提取应返回 None
#[test]
fn zero_copy_null_makes_non_homogeneous() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(10));
    block.push(ColumnValue::Null);
    assert!(!block.is_homogeneous_i64());
    assert!(block.extract_i64_slice().is_none());
}

/// 同质 Float64 列提取
#[test]
fn zero_copy_homogeneous_f64_extracts_cleanly() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Float64(1.1));
    block.push(ColumnValue::Float64(2.2));
    let slice = block.extract_f64_slice().expect("应成功提取");
    assert_eq!(slice.len(), 2);
    assert!((slice[0] - 1.1).abs() < f64::EPSILON);
}

/// 同质 Bool 列提取保留顺序
#[test]
fn zero_copy_bool_slice_extracts_in_order() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Bool(true));
    block.push(ColumnValue::Bool(false));
    block.push(ColumnValue::Bool(true));
    let slice = block.extract_bool_slice().expect("应成功提取");
    assert_eq!(slice, vec![true, false, true]);
}

/// 字符串引用提取应将 Null 与非字符串值统一为 None
#[test]
fn zero_copy_str_refs_preserve_none_for_null_and_non_string() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::String("hello".into()));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::Int64(42));
    let refs = block.extract_str_refs();
    assert_eq!(refs.len(), 3);
    assert_eq!(refs[0], Some("hello"));
    assert_eq!(refs[1], None);
    assert_eq!(refs[2], None);
}
