//! Plan 9 测试迁移：alt_index::art 集成测试（迁移自 src/storage/alt_index/art.rs）。
//!
//! 验证 ART（自适应基数树）的插入与查找行为：
//! - 多个不同键能被正确插入并查回
//! - 高位字节相同、低位字节不同的键在 Inner 节点分裂后仍能正确路由

use pks_db::storage::alt_index::art::ArtNode;
use proptest::prelude::*;

/// 插入 3 个不同键后，应能逐一查回，未插入的键返回 None。
#[test]
fn art_insert_then_lookup_returns_correct_values() {
    // Arrange
    let mut art = ArtNode::new();

    // Act
    art.insert(100, 1, 0);
    art.insert(200, 2, 0);
    art.insert(300, 3, 0);

    // Assert — 已插入的全命中，未插入的返回 None
    assert_eq!(art.lookup(100, 0), Some(1));
    assert_eq!(art.lookup(200, 0), Some(2));
    assert_eq!(art.lookup(300, 0), Some(3));
    assert_eq!(art.lookup(400, 0), None);
}

/// 共享高位字节、低位字节不同的键应触发 Inner 分裂，但仍能独立查回。
#[test]
fn art_handles_keys_sharing_high_bytes_via_inner_split() {
    // Arrange
    let mut art = ArtNode::new();

    // Act
    art.insert(0x0001_0000i64, 10, 0);
    art.insert(0x0001_0001i64, 20, 0);
    art.insert(0x0002_0000i64, 30, 0);

    // Assert
    assert_eq!(art.lookup(0x0001_0000i64, 0), Some(10));
    assert_eq!(art.lookup(0x0001_0001i64, 0), Some(20));
    assert_eq!(art.lookup(0x0002_0000i64, 0), Some(30));
}

/// 重复插入同一 key 应覆盖 value，而不是保留旧值。
#[test]
fn art_insert_same_key_overwrites_value() {
    // Arrange
    let mut art = ArtNode::new();

    // Act
    art.insert(42, 1, 0);
    art.insert(42, 999, 0);

    // Assert
    assert_eq!(art.lookup(42, 0), Some(999));
}

/// i64 极值与负数 key 应按 big-endian 字节路径稳定查回。
#[test]
fn art_handles_i64_extreme_and_negative_keys() {
    // Arrange
    let mut art = ArtNode::new();
    let cases = [
        (i64::MIN, 1usize),
        (-1, 2),
        (0, 3),
        (i64::MAX, 4),
    ];

    // Act
    for (key, value) in cases {
        art.insert(key, value, 0);
    }

    // Assert
    for (key, value) in cases {
        assert_eq!(art.lookup(key, 0), Some(value), "key={key} 应命中");
    }
    assert_eq!(art.lookup(123456789, 0), None);
}

/// depth>=8 的叶子节点同 key 可更新，异 key 保持 None，避免越界访问 key bytes。
#[test]
fn art_depth_eight_leaf_update_is_safe_and_exact() {
    // Arrange
    let mut leaf = ArtNode::Leaf { key: 7, value: 10 };

    // Act
    leaf.insert(7, 20, 8);
    leaf.insert(8, 30, 8);

    // Assert
    assert_eq!(leaf.lookup(7, 8), Some(20));
    assert_eq!(leaf.lookup(8, 8), None);
}

/// depth>=8 的 Empty/Inner 插入应安全 no-op，lookup 返回 None。
#[test]
fn art_depth_eight_non_leaf_insert_is_safe_noop() {
    // Arrange
    let mut empty = ArtNode::new();
    let mut inner = ArtNode::new();
    inner.insert(1, 1, 0);
    inner.insert(2, 2, 0);

    // Act
    empty.insert(1, 1, 8);
    inner.insert(3, 3, 8);

    // Assert
    assert_eq!(empty.lookup(1, 8), None);
    assert_eq!(inner.lookup(3, 8), None);
    assert_eq!(inner.lookup(1, 0), Some(1));
}

/// clone 后修改副本应通过深拷贝保持原树不受影响。
/// （Box 语义：clone 产生独立副本，修改 clone 不影响原树）
#[test]
fn art_clone_then_mutate_clone_preserves_original_tree() {
    // Arrange
    let mut original = ArtNode::new();
    original.insert(0x0001_0000, 10, 0);
    original.insert(0x0001_0001, 20, 0);
    let mut cloned = original.clone();

    // Act
    cloned.insert(0x0001_0001, 200, 0);
    cloned.insert(0x0001_0002, 300, 0);

    // Assert
    assert_eq!(original.lookup(0x0001_0001, 0), Some(20));
    assert_eq!(original.lookup(0x0001_0002, 0), None);
    assert_eq!(cloned.lookup(0x0001_0001, 0), Some(200));
    assert_eq!(cloned.lookup(0x0001_0002, 0), Some(300));
}

proptest! {
    /// 任意 key/value 序列插入后，每个 key 的 lookup 应等于最后一次插入的 value。
    #[test]
    fn art_lookup_returns_last_inserted_value(
        pairs in proptest::collection::vec((any::<i64>(), 0usize..10_000usize), 1..64)
    ) {
        // Arrange
        let mut art = ArtNode::new();
        let mut expected = std::collections::BTreeMap::new();

        // Act
        for (key, value) in pairs {
            art.insert(key, value, 0);
            expected.insert(key, value);
        }

        // Assert
        for (key, value) in expected {
            prop_assert_eq!(art.lookup(key, 0), Some(value));
        }
    }
}
