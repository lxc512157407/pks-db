//! 列式 Hash Join（i64/String key）的集成测试
//!
//! 迁移自 src/executor/columnar_ops/columnar_join.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 INNER JOIN 基本匹配/无匹配/重复 key、LEFT JOIN NULL 侧标记、String key JOIN。

use pks_db::executor::columnar_ops::columnar_join::{
    columnar_hash_join_i64, columnar_hash_join_str, columnar_left_hash_join_i64,
};

/// 验证 i64 key INNER JOIN 能正确匹配两侧共同 key
#[test]
fn columnar_join_inner_i64_basic_match() {
    // Arrange — left[1]=2 与 right[0]=2 匹配，left[2]=3 与 right[1]=3 匹配
    let left = vec![1, 2, 3];
    let right = vec![2, 3, 4];

    // Act
    let matches = columnar_hash_join_i64(&left, &right);

    // Assert
    assert_eq!(matches.len(), 2);
    assert!(matches.contains(&(1, 0)));
    assert!(matches.contains(&(2, 1)));
}

/// 验证 i64 key INNER JOIN 无匹配时返回空
#[test]
fn columnar_join_inner_i64_no_match() {
    // Arrange — 两侧 key 完全不交集
    let left = vec![1, 2];
    let right = vec![3, 4];

    // Act
    let matches = columnar_hash_join_i64(&left, &right);

    // Assert
    assert!(matches.is_empty());
}

/// 验证 String key INNER JOIN 的匹配行为
#[test]
fn columnar_join_inner_str_basic() {
    // Arrange — 只有 "bob" 同时出现在两侧
    let left = vec!["alice".into(), "bob".into()];
    let right = vec!["bob".into(), "charlie".into()];

    // Act
    let matches = columnar_hash_join_str(&left, &right);

    // Assert — left[1]="bob" 匹配 right[0]="bob"
    assert_eq!(matches, vec![(1, 0)]);
}

/// 验证 LEFT JOIN 无匹配行用 usize::MAX 标记 NULL 侧
#[test]
fn columnar_join_left_i64_null_side() {
    // Arrange — left[1]=2 能匹配 right[0]=2，其余无匹配
    let left = vec![1, 2, 3];
    let right = vec![2];

    // Act
    let matches = columnar_left_hash_join_i64(&left, &right);

    // Assert — 3 行全部保留：无匹配的两行用 usize::MAX 标记
    assert_eq!(matches.len(), 3);
    assert!(matches.contains(&(0, usize::MAX)));
    assert!(matches.contains(&(1, 0)));
    assert!(matches.contains(&(2, usize::MAX)));
}

/// 验证 INNER JOIN 对重复 key 的笛卡尔展开（3 left × 2 right = 6 matches）
#[test]
fn columnar_join_inner_duplicate_keys() {
    // Arrange — 所有 key 均为 5，应产生 3*2=6 条匹配
    let left = vec![5, 5, 5];
    let right = vec![5, 5];

    // Act
    let matches = columnar_hash_join_i64(&left, &right);

    // Assert
    assert_eq!(matches.len(), 6);
}
