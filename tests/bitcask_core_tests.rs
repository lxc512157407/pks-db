//! Plan 9 测试迁移：storage::bitcask::core 集成测试（迁移自 src/storage/bitcask/core.rs）。
//!
//! 通过 BitcaskCore 的 StorageCore trait 验证字节级 KV 契约：
//! put/get/exists/delete/overwrite 的端到端行为。

use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;

/// 写入的键应能被原值读回。
#[test]
fn bitcask_core_put_then_get_roundtrips_value() {
    // Arrange
    let core = BitcaskCore::open_memory().expect("创建 BitcaskCore 失败");

    // Act
    core.put_raw(b"key1", b"hello world")
        .expect("put_raw 应成功");

    // Assert
    assert_eq!(
        core.get_raw(b"key1").expect("get_raw 应成功"),
        Some(b"hello world".to_vec())
    );
}

/// delete 后，exists_raw 应返回 false。
#[test]
fn bitcask_core_delete_makes_key_not_exist() {
    // Arrange
    let core = BitcaskCore::open_memory().expect("创建 BitcaskCore 失败");
    core.put_raw(b"k1", b"v1").expect("put_raw 应成功");
    assert!(core.exists_raw(b"k1").expect("exists_raw 应成功"));

    // Act
    core.delete_raw(b"k1").expect("delete_raw 应成功");

    // Assert
    assert!(!core.exists_raw(b"k1").expect("exists_raw 应成功"));
}

/// 同键多次写入应以最后一次为准（覆盖语义）。
#[test]
fn bitcask_core_overwrite_keeps_latest_value() {
    // Arrange
    let core = BitcaskCore::open_memory().expect("创建 BitcaskCore 失败");

    // Act — 先写 old，再覆盖为 new
    core.put_raw(b"k1", b"old").expect("put_raw 应成功");
    core.put_raw(b"k1", b"new").expect("put_raw 应成功");

    // Assert
    assert_eq!(
        core.get_raw(b"k1").expect("get_raw 应成功"),
        Some(b"new".to_vec())
    );
}
