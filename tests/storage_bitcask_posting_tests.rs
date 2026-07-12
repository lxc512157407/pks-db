//! storage::bitcask::field_index::posting 覆盖率驱动测试
//!
//! 对标源文件：src/storage/bitcask/field_index/posting.rs
//! 覆盖目标：100%（FieldPostingIndex 全方法 insert/remove/query_eq/values/len/
//!   is_empty/clear，含 remove 后 set 空时从 HashMap 移除的分支）。
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::bitcask::FieldPostingIndex;

// ====================================================================
// 构造 / is_empty
// ====================================================================

/// Default 构造的索引为空。
#[test]
fn posting_default_is_empty() {
    // Arrange
    let idx = FieldPostingIndex::default();

    // Act & Assert
    assert!(idx.is_empty(), "Default 构造的索引应为空");
    assert_eq!(idx.len(), 0, "空索引 len 应为 0");
}

/// 插入后索引不再为空。
#[test]
fn posting_after_insert_not_empty() {
    // Arrange
    let mut idx = FieldPostingIndex::default();

    // Act
    idx.insert("NYC", 1);

    // Assert
    assert!(!idx.is_empty());
    assert_eq!(idx.len(), 1);
}

// ====================================================================
// insert / query_eq
// ====================================================================

/// insert + query_eq 基本正确性。
#[test]
fn posting_insert_query_eq_basic() {
    // Arrange
    let mut idx = FieldPostingIndex::default();

    // Act
    idx.insert("NYC", 10);
    idx.insert("NYC", 20);
    idx.insert("LA", 30);

    // Assert — NYC 集合含两个 ptr
    let nyc = idx.query_eq("NYC");
    assert_eq!(nyc.len(), 2);
    assert!(nyc.contains(&10));
    assert!(nyc.contains(&20));

    // LA 集合含一个 ptr
    let la = idx.query_eq("LA");
    assert_eq!(la.len(), 1);
    assert!(la.contains(&30));
}

/// query_eq 查询不存在的值返回空 HashSet。
#[test]
fn posting_query_eq_nonexistent_returns_empty() {
    // Arrange
    let idx = FieldPostingIndex::default();

    // Act
    let result = idx.query_eq("nonexistent");

    // Assert
    assert!(result.is_empty());
}

/// insert 同一 (value, ptr) 多次不重复（HashSet 去重）。
#[test]
fn posting_insert_same_value_ptr_idempotent() {
    // Arrange
    let mut idx = FieldPostingIndex::default();

    // Act — 同一 (value, ptr) 插入 3 次
    idx.insert("NYC", 1);
    idx.insert("NYC", 1);
    idx.insert("NYC", 1);

    // Assert — 仍是单个元素
    assert_eq!(idx.query_eq("NYC").len(), 1);
    assert_eq!(idx.len(), 1);
}

// ====================================================================
// remove
// ====================================================================

/// remove 移除指定 record_ptr。
#[test]
fn posting_remove_deletes_record_ptr() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 10);
    idx.insert("NYC", 20);

    // Act
    idx.remove("NYC", 10);

    // Assert — 10 已移除，20 保留
    let nyc = idx.query_eq("NYC");
    assert_eq!(nyc.len(), 1);
    assert!(!nyc.contains(&10));
    assert!(nyc.contains(&20));
}

/// remove 移除集合最后一个元素时，自动从 HashMap 删除该 key（覆盖源码 line 28-30 分支）。
#[test]
fn posting_remove_last_element_clears_key() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 10);

    // Act
    idx.remove("NYC", 10);

    // Assert — key "NYC" 应已从 HashMap 移除（query_eq 返回空）
    assert_eq!(idx.query_eq("NYC").len(), 0);
    assert_eq!(idx.values().len(), 0, "NYC key 应已从 postings 移除");
    assert!(idx.is_empty(), "移除最后一个元素后应整体为空");
}

/// remove 不存在的 value 不 panic，索引不变。
#[test]
fn posting_remove_nonexistent_value_no_panic() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 10);

    // Act — 不存在的 value
    idx.remove("LA", 99);

    // Assert — 索引不变
    assert!(!idx.is_empty());
    assert_eq!(idx.query_eq("NYC").len(), 1);
}

/// remove 不存在的 ptr 不 panic，索引不变。
#[test]
fn posting_remove_nonexistent_ptr_no_panic() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 10);

    // Act — 存在 value 但不存在 ptr
    idx.remove("NYC", 999);

    // Assert — 索引不变
    assert_eq!(idx.query_eq("NYC").len(), 1);
}

// ====================================================================
// values
// ====================================================================

/// values 返回所有 key（去重）。
#[test]
fn posting_values_returns_all_keys() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 1);
    idx.insert("LA", 2);
    idx.insert("SF", 3);

    // Act
    let mut vals = idx.values();
    vals.sort();

    // Assert
    assert_eq!(
        vals,
        vec!["LA".to_string(), "NYC".to_string(), "SF".to_string()]
    );
}

/// 空索引 values 返回空 Vec。
#[test]
fn posting_values_empty_returns_empty_vec() {
    // Arrange
    let idx = FieldPostingIndex::default();

    // Act
    let vals = idx.values();

    // Assert
    assert!(vals.is_empty());
}

// ====================================================================
// len
// ====================================================================

/// len 是所有集合 record_ptr 数的总和（去重后）。
#[test]
fn posting_len_sums_all_ptrs() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 1);
    idx.insert("NYC", 2);
    idx.insert("LA", 3);
    idx.insert("SF", 4);
    idx.insert("SF", 5);
    idx.insert("SF", 6);

    // Act & Assert — 6 个 record_ptr
    assert_eq!(idx.len(), 6);
}

// ====================================================================
// clear
// ====================================================================

/// clear 清空所有 postings。
#[test]
fn posting_clear_empties_index() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 1);
    idx.insert("LA", 2);

    // Act
    idx.clear();

    // Assert
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
    assert_eq!(idx.values().len(), 0);
}

/// clear 后可继续插入。
#[test]
fn posting_clear_then_insert_works() {
    // Arrange
    let mut idx = FieldPostingIndex::default();
    idx.insert("NYC", 1);
    idx.clear();

    // Act
    idx.insert("SF", 100);

    // Assert
    assert!(!idx.is_empty());
    assert_eq!(idx.query_eq("SF").len(), 1);
    assert!(idx.query_eq("SF").contains(&100));
}
