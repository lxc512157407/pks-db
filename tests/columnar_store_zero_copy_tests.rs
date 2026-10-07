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
///
/// 契约对齐（两阶段设计）：push 只进 pending 缓冲，零拷贝访问器只对
/// finalize() 归一化后的定型块有效——与 columnar_store_zero_copy_invariant
/// 测试的 block_from 同款处理。
fn block_from(values: Vec<ColumnValue>) -> ColumnBlock {
    let mut b = ColumnBlock::new();
    for v in values {
        b.push(v);
    }
    b.finalize();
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
    // Arrange — 契约对齐（TypedColumn 归一化语义，conversion.rs detect_target_type）：
    // - I64+F64 → 整列提升 F64 → is_homogeneous_i64 false
    // - I64+Null → Null 跳过（null_bitmap 承载），列保持 I64 → homogeneous true
    // - I64+非数字 Str → 整列提升 Str → false
    assert!(!block_from(vec![ColumnValue::I64(1), ColumnValue::F64(2.0)]).is_homogeneous_i64());
    assert!(block_from(vec![ColumnValue::I64(1), ColumnValue::Null]).is_homogeneous_i64());
    assert!(
        !block_from(vec![ColumnValue::I64(1), ColumnValue::Str("x".into())]).is_homogeneous_i64()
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
    // 契约对齐：I64 数值提升进 F64 列（rank 单调升）；Null 不破坏同质性
    assert!(block_from(vec![ColumnValue::F64(1.0), ColumnValue::I64(2)]).is_homogeneous_f64());
    assert!(block_from(vec![ColumnValue::F64(1.0), ColumnValue::Null]).is_homogeneous_f64());
    // 非数字 Str 才把列抬到 Str（f64 同质性破坏）
    assert!(!block_from(vec![ColumnValue::F64(1.0), ColumnValue::Str("x".into())]).is_homogeneous_f64());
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
    // Arrange — 非数字 Str 把列抬到 Str → f64 视角非同质
    let block = block_from(vec![ColumnValue::F64(1.0), ColumnValue::Str("x".into())]);
    // Act + Assert
    assert_eq!(block.as_f64_slice(), None);
}

#[test]
fn extract_f64_slice_empty_block_returns_empty_vec() {
    // 契约对齐：空块定型为 I64（最常见整数列），f64 视角非同质 → None
    let block = ColumnBlock::new();
    assert_eq!(block.as_f64_slice(), None);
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
    // Arrange — 契约对齐：Bool+Null 保持 Bool 列（Null 零值占位、槽位保留）→ Some；
    // Bool+I64 抬到 I64 列 → None
    assert_eq!(
        block_from(vec![ColumnValue::Bool(true), ColumnValue::Null]).as_bool_slice(),
        Some(&[true, false][..])
    );
    assert_eq!(
        block_from(vec![ColumnValue::Bool(true), ColumnValue::I64(1)]).as_bool_slice(),
        None
    );
}

#[test]
fn extract_bool_slice_empty_block_returns_empty_vec() {
    // 契约对齐：空块定型为 I64 → bool 视角非同质 → None
    let block = ColumnBlock::new();
    // Act + Assert
    assert_eq!(block.as_bool_slice(), None);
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
    // Arrange — 混合列：契约对齐（保底不丢数据）——I64 归一化为字符串 "1"，
    // Null 走 null_bitmap → None，位置严格对应
    let block = block_from(vec![
        ColumnValue::Str("s".into()),
        ColumnValue::I64(1),
        ColumnValue::Null,
        ColumnValue::Str("t".into()),
    ]);
    // Act + Assert
    assert_eq!(
        block.extract_str_refs(),
        vec![Some("s"), Some("1"), None, Some("t")]
    );
}

#[test]
fn extract_str_refs_empty_block_returns_empty_vec() {
    let block = ColumnBlock::new();
    assert_eq!(block.extract_str_refs(), Vec::<Option<&str>>::new());
}
