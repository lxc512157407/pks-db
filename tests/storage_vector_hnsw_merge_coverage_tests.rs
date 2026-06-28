//! vector::hnsw::merge 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/vector/hnsw/merge.rs（HnswIndex::merge 合并另一索引）
//! 覆盖分支：
//! - other.is_empty() → 直接 return（空索引分支）
//! - dim 不匹配 → 直接 return（防御分支）
//! - 正常合并：跳过 ID 冲突，逐个 insert 非冲突向量
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

/// 构造指定 dim 的最小可用 HnswConfig。
fn cfg(dim: usize) -> HnswConfig {
    HnswConfig {
        dim,
        metric: DistanceMetric::L2,
        ..Default::default()
    }
}

// ====================================================================
// 分支 1：other 为空，merge 直接返回，self 不变
// ====================================================================

/// 合并空索引：self 保持原样（len 不变）。
#[test]
fn merge_empty_other_does_not_change_self() {
    // Arrange — self 有 2 个向量
    let mut a = HnswIndex::new(cfg(4));
    a.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    a.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    let before = a.len();

    // Act — 合并空索引
    let empty = HnswIndex::new(cfg(4));
    a.merge(&empty);

    // Assert — self 向量数不变
    assert_eq!(a.len(), before, "合并空索引不应改变 self 向量数");
}

// ====================================================================
// 分支 2：dim 不匹配，merge 直接返回（防御）
// ====================================================================

/// 合并不同维度的索引：self 不变（防御性 return）。
#[test]
fn merge_mismatched_dim_does_not_change_self() {
    // Arrange — self dim=4，有 2 个向量
    let mut a = HnswIndex::new(cfg(4));
    a.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    a.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    let before = a.len();

    // Act — other dim=8，不匹配
    let mut b = HnswIndex::new(cfg(8));
    b.insert(10, vec![1.0; 8]);
    a.merge(&b);

    // Assert — dim 不匹配应防御性 return，self 不变
    assert_eq!(a.len(), before, "dim 不匹配时 self 不应被修改");
}

// ====================================================================
// 分支 3：正常合并 — 无冲突向量被加入 self
// ====================================================================

/// 合并无 ID 冲突的两个索引：self 向量数 = 合并前 self + other 全部。
#[test]
fn merge_distinct_ids_adds_all_other_vectors() {
    // Arrange — a 有 2 个向量（id=1,2），b 有 2 个向量（id=10,11）
    let mut a = HnswIndex::new(cfg(4));
    a.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    a.insert(2, vec![0.0, 1.0, 0.0, 0.0]);

    let mut b = HnswIndex::new(cfg(4));
    b.insert(10, vec![0.0, 0.0, 1.0, 0.0]);
    b.insert(11, vec![0.0, 0.0, 0.0, 1.0]);

    // Act
    a.merge(&b);

    // Assert — a 应有 4 个向量（1,2,10,11）
    assert_eq!(a.len(), 4, "合并无冲突 ID 应加入 other 全部向量");
    assert!(a.get(1).is_some(), "原 id=1 仍存在");
    assert!(a.get(2).is_some(), "原 id=2 仍存在");
    assert!(a.get(10).is_some(), "合并后 id=10 存在");
    assert!(a.get(11).is_some(), "合并后 id=11 存在");
}

/// 合并后 self 能搜到来自 other 的向量。
#[test]
fn merge_makes_other_vectors_searchable() {
    // Arrange — a 有向量 [1,0,0,0]，b 有向量 [0,1,0,0]
    let mut a = HnswIndex::new(cfg(4));
    a.insert(1, vec![1.0, 0.0, 0.0, 0.0]);

    let mut b = HnswIndex::new(cfg(4));
    b.insert(200, vec![0.0, 1.0, 0.0, 0.0]);

    // Act
    a.merge(&b);

    // Assert — 在 a 中搜 [0,1,0,0] 应返回 id=200（来自 b）
    let results = a.search(&[0.0f32, 1.0, 0.0, 0.0], 1);
    assert!(!results.is_empty(), "应能搜到合并后的向量");
    assert_eq!(results[0].0, 200, "最近邻应为来自 b 的 id=200");
}

// ====================================================================
// 分支 3b：ID 冲突 — 冲突 ID 被跳过，不覆盖
// ====================================================================

/// 合并时 ID 冲突的向量被跳过（不覆盖 self 已有向量）。
#[test]
fn merge_skips_conflicting_ids_preserving_self() {
    // Arrange — a 和 b 都有 id=1，但向量不同
    let mut a = HnswIndex::new(cfg(4));
    a.insert(1, vec![1.0, 0.0, 0.0, 0.0]); // a 的 id=1
    a.insert(2, vec![0.0, 1.0, 0.0, 0.0]);

    let mut b = HnswIndex::new(cfg(4));
    b.insert(1, vec![9.0, 9.0, 9.0, 9.0]); // b 的 id=1（冲突）
    b.insert(3, vec![0.0, 0.0, 1.0, 0.0]); // b 的 id=3（不冲突）

    // Act
    a.merge(&b);

    // Assert — a 中 id=1 仍是 a 的原向量（被 b 冲突跳过），id=3 被合并
    assert_eq!(a.len(), 3, "应保留 a 的 2 个 + 合并 b 的 id=3");
    let v1 = a.get(1).expect("id=1 应存在");
    // a 的原向量 [1,0,0,0] 被保留，而非 b 的 [9,9,9,9]
    assert_eq!(*v1, vec![1.0, 0.0, 0.0, 0.0], "冲突 id 应保留 self 原向量");
    assert!(a.get(3).is_some(), "非冲突 id=3 应被合并");
}

/// 合并含部分冲突的索引：仅冲突项被跳过，其余全部加入。
#[test]
fn merge_partial_conflict_only_skips_overlapping() {
    // Arrange — a 有 id=1,2,3；b 有 id=2(冲突),4,5
    let mut a = HnswIndex::new(cfg(4));
    a.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    a.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    a.insert(3, vec![0.0, 0.0, 1.0, 0.0]);

    let mut b = HnswIndex::new(cfg(4));
    b.insert(2, vec![5.0; 4]); // 冲突
    b.insert(4, vec![1.0; 4]); // 不冲突
    b.insert(5, vec![2.0; 4]); // 不冲突

    // Act
    a.merge(&b);

    // Assert — a 应有 id=1,2,3,4,5（共 5 个），id=2 仍是 a 的原向量
    assert_eq!(a.len(), 5, "应合并 b 中 2 个非冲突向量");
    let v2 = a.get(2).expect("id=2 应存在");
    assert_eq!(*v2, vec![0.0, 1.0, 0.0, 0.0], "冲突 id=2 应保留 a 的原向量");
    assert!(a.get(4).is_some());
    assert!(a.get(5).is_some());
}

// ====================================================================
// 边界与组合
// ====================================================================

/// 两个空索引合并：结果仍为空。
#[test]
fn merge_two_empty_indices_stays_empty() {
    // Arrange
    let mut a = HnswIndex::new(cfg(4));
    let b = HnswIndex::new(cfg(4));

    // Act
    a.merge(&b);

    // Assert
    assert!(a.is_empty(), "两个空索引合并应仍为空");
}

/// 合并后 self 向量内容正确（值不被破坏）。
#[test]
fn merge_preserves_vector_values() {
    // Arrange
    let mut a = HnswIndex::new(cfg(3));
    a.insert(1, vec![1.0, 2.0, 3.0]);

    let mut b = HnswIndex::new(cfg(3));
    b.insert(50, vec![4.0, 5.0, 6.0]);

    // Act
    a.merge(&b);

    // Assert — 合并后向量值与原始一致
    assert_eq!(a.get(1), Some(&vec![1.0, 2.0, 3.0]));
    assert_eq!(a.get(50), Some(&vec![4.0, 5.0, 6.0]));
}

/// 连续合并多个索引：向量数累加。
#[test]
fn merge_multiple_indices_accumulates() {
    // Arrange — a, b, c 三个索引，互不冲突
    let mut a = HnswIndex::new(cfg(2));
    a.insert(1, vec![1.0, 0.0]);

    let mut b = HnswIndex::new(cfg(2));
    b.insert(2, vec![0.0, 1.0]);

    let mut c = HnswIndex::new(cfg(2));
    c.insert(3, vec![1.0, 1.0]);

    // Act — 连续合并 b 和 c
    a.merge(&b);
    a.merge(&c);

    // Assert — a 应有全部 3 个向量
    assert_eq!(a.len(), 3);
    assert!(a.get(1).is_some());
    assert!(a.get(2).is_some());
    assert!(a.get(3).is_some());
}

/// 合并大索引（b 向量数 > a）：正确合并全部。
#[test]
fn merge_larger_other_into_smaller_self() {
    // Arrange — a 有 1 个，b 有 5 个
    let mut a = HnswIndex::new(cfg(2));
    a.insert(100, vec![1.0, 0.0]);

    let mut b = HnswIndex::new(cfg(2));
    for i in 0u64..5 {
        b.insert(i, vec![i as f32, (i as f32) + 1.0]);
    }

    // Act
    a.merge(&b);

    // Assert — a 应有 6 个向量
    assert_eq!(a.len(), 6, "1 + 5 = 6");
    assert!(a.get(100).is_some());
    for i in 0u64..5 {
        assert!(a.get(i).is_some(), "id={i} 应存在");
    }
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：合并两个无 ID 冲突的索引，结果 len = a.len() + b.len()。
    #[test]
    fn merge_distinct_ids_len_is_sum(
        a_count in 1usize..8,
        b_count in 1usize..8,
    ) {
        // Arrange — a 用 id 0..a_count，b 用 id 100..100+b_count（无冲突）
        let mut a = HnswIndex::new(cfg(4));
        for i in 0..a_count {
            a.insert(i as u64, vec![i as f32, 0.0, 0.0, 0.0]);
        }
        let mut b = HnswIndex::new(cfg(4));
        for j in 0..b_count {
            b.insert(100 + j as u64, vec![0.0, j as f32, 0.0, 0.0]);
        }

        // Act
        a.merge(&b);

        // Assert
        prop_assert_eq!(a.len(), a_count + b_count, "无冲突合并 len 应为两者之和");
    }

    /// 不变量：dim 不匹配时，无论 other 有多少向量，self len 恒不变。
    #[test]
    fn merge_mismatched_dim_never_changes_self(
        a_count in 0usize..5,
        b_count in 1usize..5,
    ) {
        // Arrange — a dim=4，b dim=8（不匹配）
        let mut a = HnswIndex::new(cfg(4));
        for i in 0..a_count {
            a.insert(i as u64, vec![i as f32; 4]);
        }
        let before = a.len();

        let mut b = HnswIndex::new(cfg(8));
        for j in 0..b_count {
            b.insert(1000 + j as u64, vec![j as f32; 8]);
        }

        // Act
        a.merge(&b);

        // Assert — dim 不匹配，self 不变
        prop_assert_eq!(a.len(), before, "dim 不匹配时 self len 不应变");
    }
}
