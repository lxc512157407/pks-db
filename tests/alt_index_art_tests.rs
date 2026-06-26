//! Plan 9 测试迁移：alt_index::art 集成测试（迁移自 src/storage/alt_index/art.rs）。
//!
//! 验证 ART（自适应基数树）的插入与查找行为：
//! - 多个不同键能被正确插入并查回
//! - 高位字节相同、低位字节不同的键在 Inner 节点分裂后仍能正确路由

use pks_db::storage::alt_index::art::ArtNode;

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
