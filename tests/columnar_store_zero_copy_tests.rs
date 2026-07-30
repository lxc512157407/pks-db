//! columnar_store::zero_copy 模块 AAA 精确断言测试（铁律 16/17）
//!
//! 覆盖 ZeroCopyColumn trait（impl for ColumnBlock）全部方法的全分支：
//! - is_homogeneous_i64 / is_homogeneous_f64：全同质 true / 含异质 false / 空 true
//! - extract_i64_slice / extract_f64_slice：同质返回值 / 非同质 None / 空返回空 Vec
//! - extract_bool_slice：全 Bool 返回值 / 含非 Bool None / 空返回空 Vec
//! - extract_str_refs：String→Some / Null→None / 其他类型→None（_ 分支）

use pks_db::storage::columnar_store::block::ColumnBlock;
use pks_db::storage::columnar_store::types::ColumnValue;
use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;

/// 用一系列值构造 ColumnBlock（自动维护 null_bitmap / row_count）
fn block_from(values: Vec<ColumnValue>) -> ColumnBlock {
    let mut b = ColumnBlock::new();
    for v in values {
        b.push(v);
    }
    b
}

// ════════════════════════════════════════════════════════════════════════
// is_homogeneous_i64
// ════════════════════════════════════════════════════════════════════════

#[test]
fn homogeneous_i64_all_int64_is_true() {
    // Arrange
    let block = block_from(vec![ColumnValue::I64(1), ColumnValue::I64(2)]);
    // Act + Assert
    assert!(block.is_homogeneous_i64());
}

#[test]
fn homogeneous_i64_false_when_contains_non_int64() {
    // Arrange — 含 Float64 / Null / String 均破坏同质性
    assert!(
        !block_from(vec![ColumnValue::I64(1), ColumnValue::F64(2.0)]).is_homogeneous_i64()
    );
    assert!(!block_from(vec![ColumnValue::I64(1), ColumnValue::Null]).is_homogeneous_i64());
    assert!(
        !block_from(vec![ColumnValue::I64(1), ColumnValue::Str("x".into())])
            .is_homogeneous_i64()
    );
}

#[test]
fn homogeneous_i64_empty_block_is_true() {
    // Arrange — 空列，all() 对空迭代返回 true
    let block = ColumnBlock::new();
    // Act + Assert
    assert!(block.is_homogeneous_i64());
}

// ════════════════════════════════════════════════════════════════════════
// is_homogeneous_f64
// ════════════════════════════════════════════════════════════════════════

#[test]
fn homogeneous_f64_all_float64_is_true() {
    let block = block_from(vec![ColumnValue::F64(1.0), ColumnValue::F64(2.5)]);
    assert!(block.is_homogeneous_f64());
}

#[test]
fn homogeneous_f64_false_when_contains_non_float64() {
    assert!(
        !block_from(vec![ColumnValue::F64(1.0), ColumnValue::I64(2)]).is_homogeneous_f64()
    );
    assert!(!block_from(vec![ColumnValue::F64(1.0), ColumnValue::Null]).is_homogeneous_f64());
}

// ════════════════════════════════════════════════════════════════════════
// extract_i64_slice
// ════════════════════════════════════════════════════════════════════════

#[test]
fn extract_i64_slice_homogeneous_returns_all_values_in_order() {
    // Arrange
    let block = block_from(vec![
        ColumnValue::I64(10),
        ColumnValue::I64(-5),
        ColumnValue::I64(0),
    ]);
    // Act
    let result = block.as_i64_slice();
    // Assert — 精确值 + 顺序
    assert_eq!(result, Some(&[10, -5, 0][..]));
}

#[test]
fn extract_i64_slice_non_homogeneous_returns_none() {
    // Arrange — 含 Float64 破坏同质性
    let block = block_from(vec![ColumnValue::I64(1), ColumnValue::F64(2.0)]);
    // Act + Assert
    assert_eq!(block.as_i64_slice(), None);
}

#[test]
fn extract_i64_slice_empty_block_returns_empty_vec() {
    // Arrange — 空列同质（all 空为 true），返回 Some(空 Vec)
    let block = ColumnBlock::new();
    // Act + Assert
    assert_eq!(block.as_i64_slice(), Some(&[][..]));
}

// ════════════════════════════════════════════════════════════════════════
// extract_f64_slice
// ════════════════════════════════════════════════════════════════════════

#[test]
fn extract_f64_slice_homogeneous_returns_all_values_in_order() {
    let block = block_from(vec![ColumnValue::F64(1.5), ColumnValue::F64(2.5)]);
    assert_eq!(block.as_f64_slice(), Some(&[1.5, 2.5][..]));
}

#[test]
fn extract_f64_slice_non_homogeneous_returns_none() {
    let block = block_from(vec![ColumnValue::F64(1.0), ColumnValue::I64(2)]);
    assert_eq!(block.as_f64_slice(), None);
}

#[test]
fn extract_f64_slice_empty_block_returns_empty_vec() {
    let block = ColumnBlock::new();
    assert_eq!(block.as_f64_slice(), Some(&[][..]));
}

// ════════════════════════════════════════════════════════════════════════
// extract_bool_slice
// ════════════════════════════════════════════════════════════════════════

#[test]
fn extract_bool_slice_all_bool_returns_values_in_order() {
    let block = block_from(vec![ColumnValue::Bool(true), ColumnValue::Bool(false)]);
    assert_eq!(block.as_bool_slice(), Some(&[true, false][..]));
}

#[test]
fn extract_bool_slice_with_non_bool_returns_none() {
    // Arrange — 含 Null / Int64 / Float64 / String 均破坏
    assert_eq!(
        block_from(vec![ColumnValue::Bool(true), ColumnValue::Null]).as_bool_slice(),
        None
    );
    assert_eq!(
        block_from(vec![ColumnValue::Bool(true), ColumnValue::I64(1)]).as_bool_slice(),
        None
    );
}

#[test]
fn extract_bool_slice_empty_block_returns_empty_vec() {
    // Arrange — 空列 any() 为 false，返回 Some(空 Vec)
    let block = ColumnBlock::new();
    // Act + Assert
    assert_eq!(block.as_bool_slice(), Some(&[][..]));
}

// ════════════════════════════════════════════════════════════════════════
// extract_str_refs
// ════════════════════════════════════════════════════════════════════════

#[test]
fn extract_str_refs_string_values_return_some() {
    // Arrange
    let block = block_from(vec![
        ColumnValue::Str("alpha".into()),
        ColumnValue::Str("beta".into()),
    ]);
    // Act
    let result = block.extract_str_refs();
    // Assert
    assert_eq!(result, vec![Some("alpha"), Some("beta")]);
}

#[test]
fn extract_str_refs_null_returns_none() {
    // Arrange — Null 走 match 的 Null 分支 → None
    let block = block_from(vec![ColumnValue::Str("x".into()), ColumnValue::Null]);
    // Act + Assert
    assert_eq!(block.extract_str_refs(), vec![Some("x"), None]);
}

#[test]
fn extract_str_refs_non_string_non_null_types_return_none() {
    // Arrange — Int64/Float64/Bool 走 match 的 _ 分支 → None
    let block = block_from(vec![
        ColumnValue::I64(1),
        ColumnValue::F64(2.0),
        ColumnValue::Bool(true),
    ]);
    // Act + Assert
    assert_eq!(block.extract_str_refs(), vec![None, None, None]);
}

#[test]
fn extract_str_refs_mixed_column_preserves_positions() {
    // Arrange — 混合列：每类变体各一个，验证位置对应
    let block = block_from(vec![
        ColumnValue::Str("s".into()),
        ColumnValue::I64(1),
        ColumnValue::Null,
        ColumnValue::Str("t".into()),
    ]);
    // Act + Assert
    assert_eq!(
        block.extract_str_refs(),
        vec![Some("s"), None, None, Some("t")]
    );
}

#[test]
fn extract_str_refs_empty_block_returns_empty_vec() {
    let block = ColumnBlock::new();
    assert_eq!(block.extract_str_refs(), Vec::<Option<&str>>::new());
}
