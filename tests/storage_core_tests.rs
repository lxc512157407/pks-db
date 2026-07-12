//! Plan 9 测试迁移：storage::core 集成测试（迁移自 src/storage/core.rs）。
//!
//! 通过自定义 MemStore 验证 StorageCore trait 的基础契约：put/get/delete/exists。

use pks_db::error::PksResult;
use pks_db::storage::core::StorageCore;
use std::collections::HashMap;
use std::sync::RwLock;

/// 测试用内存存储引擎
struct MemStore {
    data: RwLock<HashMap<Vec<u8>, Vec<u8>>>,
}

impl MemStore {
    fn new() -> Self {
        Self {
            data: RwLock::new(HashMap::new()),
        }
    }
}

impl StorageCore for MemStore {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        let data = self.data.read().unwrap();
        Ok(data.get(key).cloned())
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        let mut data = self.data.write().unwrap();
        data.insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        let mut data = self.data.write().unwrap();
        data.remove(key);
        Ok(())
    }

    fn flush(&self) -> PksResult<()> {
        Ok(())
    }

    fn engine_name(&self) -> &str {
        "mem_store"
    }
}

#[test]
fn storage_core_basic_put_get_round_trip() {
    let store = MemStore::new();
    store.put_raw(b"key1", b"value1").unwrap();
    let val = store.get_raw(b"key1").unwrap();
    assert_eq!(val, Some(b"value1".to_vec()));
}

#[test]
fn storage_core_delete_removes_key() {
    let store = MemStore::new();
    store.put_raw(b"key1", b"value1").unwrap();
    store.delete_raw(b"key1").unwrap();
    let val = store.get_raw(b"key1").unwrap();
    assert_eq!(val, None);
}

#[test]
fn storage_core_exists_reflects_state() {
    let store = MemStore::new();
    assert!(!store.exists_raw(b"key1").unwrap());
    store.put_raw(b"key1", b"value1").unwrap();
    assert!(store.exists_raw(b"key1").unwrap());
}

// ==================== 从 storage_core_coverage_tests.rs 合并的测试 ====================

/// get 不存在的 key 返回 None。
#[test]
fn get_missing_key_returns_none() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    let got = core.get_raw(b"absent").unwrap();

    // Assert
    assert!(got.is_none());
}

/// put 覆盖已有值。
#[test]
fn put_overwrites_existing() {
    // Arrange
    let core = HashMapCore::new("mem");
    core.put_raw(b"k", b"old").unwrap();

    // Act
    core.put_raw(b"k", b"new").unwrap();

    // Assert
    assert_eq!(core.get_raw(b"k").unwrap(), Some(b"new".to_vec()));
}

/// put 空值能被存储和读回。
#[test]
fn put_empty_value_stored() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    core.put_raw(b"k", b"").unwrap();

    // Assert
    assert_eq!(core.get_raw(b"k").unwrap(), Some(Vec::new()));
}

/// delete 移除 key。
#[test]
fn delete_removes_key() {
    // Arrange
    let core = HashMapCore::new("mem");
    core.put_raw(b"k", b"v").unwrap();

    // Act
    core.delete_raw(b"k").unwrap();

    // Assert
    assert!(core.get_raw(b"k").unwrap().is_none());
}

/// delete 不存在的 key 是 no-op（不报错）。
#[test]
fn delete_missing_key_is_noop() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act + Assert — 不存在 key 删除不应报错
    let result = core.delete_raw(b"absent");
    assert!(result.is_ok());
}

/// exists_raw 对存在的 key 返回 true。
#[test]
fn exists_raw_some_returns_true() {
    // Arrange
    let core = HashMapCore::new("mem");
    core.put_raw(b"k", b"v").unwrap();

    // Act
    let exists = core.exists_raw(b"k").unwrap();

    // Assert
    assert!(exists);
}

/// exists_raw 对不存在的 key 返回 false。
#[test]
fn exists_raw_none_returns_false() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    let exists = core.exists_raw(b"absent").unwrap();

    // Assert
    assert!(!exists);
}

/// exists_raw 与 get_raw 一致性（get=Some ⇔ exists=true）。
#[test]
fn exists_consistent_with_get() {
    // Arrange
    let core = HashMapCore::new("mem");
    core.put_raw(b"a", b"1").unwrap();

    // Act + Assert
    assert_eq!(
        core.exists_raw(b"a").unwrap(),
        core.get_raw(b"a").unwrap().is_some()
    );
    assert_eq!(
        core.exists_raw(b"b").unwrap(),
        core.get_raw(b"b").unwrap().is_some()
    );
}

/// put_batch_raw 写入多个 key-value，全部可读。
#[test]
fn put_batch_raw_multiple_entries_all_written() {
    // Arrange
    let core = HashMapCore::new("mem");
    let entries: [(&[u8], &[u8]); 3] = [(b"k1", b"v1"), (b"k2", b"v2"), (b"k3", b"v3")];

    // Act
    core.put_batch_raw(&entries).unwrap();

    // Assert
    assert_eq!(core.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(core.get_raw(b"k2").unwrap(), Some(b"v2".to_vec()));
    assert_eq!(core.get_raw(b"k3").unwrap(), Some(b"v3".to_vec()));
}

/// put_batch_raw 空 entries 返回 Ok。
#[test]
fn put_batch_raw_empty_returns_ok() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    let result = core.put_batch_raw(&[]);

    // Assert
    assert!(result.is_ok());
}

/// put_batch_raw 全部 key 可读（all_keys_readable）。
#[test]
fn put_batch_all_keys_readable() {
    // Arrange
    let core = HashMapCore::new("mem");
    let entries: [(&[u8], &[u8]); 2] = [(b"x", b"1"), (b"y", b"2")];

    // Act
    core.put_batch_raw(&entries).unwrap();

    // Assert — 所有 key 可读
    for (k, v) in &entries {
        assert_eq!(core.get_raw(k).unwrap(), Some(v.to_vec()));
    }
}

/// put_batch_raw 中途失败：默认实现不回滚（逐条 put，失败即返回 Err）。
#[test]
fn put_batch_raw_stops_on_error_no_rollback() {
    // Arrange — fail_on_key=b"bad"，batch 第 1 个就失败
    let core = HashMapCore::with_failure("mem", b"bad".to_vec());
    let entries: [(&[u8], &[u8]); 2] = [(b"bad", b"v1"), (b"good", b"v2")];

    // Act — 第 1 个 put_raw 失败
    let result = core.put_batch_raw(&entries);

    // Assert — 返回错误，且因默认实现不回滚，"good" 未被写入（因循环在第 1 次就 break）
    assert!(result.is_err(), "应在 bad key 处返回错误");
    assert!(
        core.get_raw(b"good").unwrap().is_none(),
        "默认实现逐条执行，失败时后续 key 未写入"
    );
}

/// put_batch_raw 第一条就失败返回 Err。
#[test]
fn put_batch_raw_first_entry_fails() {
    // Arrange
    let core = HashMapCore::with_failure("mem", b"fail".to_vec());

    // Act
    let result = core.put_batch_raw(&[(b"fail", b"v"), (b"ok", b"v2")]);

    // Assert
    assert!(result.is_err());
}

/// scan_raw 默认实现返回 NotImplemented 错误。
#[test]
fn scan_raw_default_returns_not_implemented() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    let result = core.scan_raw();

    // Assert — 默认实现返回 NotImplemented
    assert!(result.is_err());
    match result.unwrap_err() {
        PksError::NotImplemented(msg) => {
            assert!(msg.contains("scan_raw"), "错误应提及 scan_raw，实际: {msg}");
        }
        _ => panic!("expected NotImplemented error"),
    }
}

/// scan_range_raw 默认实现返回 NotImplemented 错误。
#[test]
fn scan_range_raw_default_returns_not_implemented() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    let result = core.scan_range_raw(b"a", b"z");

    // Assert
    assert!(result.is_err());
    match result.unwrap_err() {
        PksError::NotImplemented(msg) => {
            assert!(
                msg.contains("scan_range_raw"),
                "错误应提及 scan_range_raw,实际: {msg}"
            );
        }
        _ => panic!("expected NotImplemented error"),
    }
}

/// scan_raw 错误消息包含引擎名。
#[test]
fn scan_raw_error_mentions_method_name() {
    // Arrange — 自定义引擎名
    let core = HashMapCore::new("test-engine");

    // Act
    let err = core.scan_raw().unwrap_err();

    // Assert
    match err {
        PksError::NotImplemented(msg) => {
            assert!(msg.contains("test-engine"), "错误应含引擎名");
        }
        _ => panic!("expected NotImplemented error"),
    }
}

/// scan_range_raw 错误消息包含引擎名。
#[test]
fn scan_range_raw_error_mentions_method_name() {
    // Arrange
    let core = HashMapCore::new("range-engine");

    // Act
    let err = core.scan_range_raw(b"x", b"y").unwrap_err();

    // Assert
    match err {
        PksError::NotImplemented(msg) => {
            assert!(msg.contains("range-engine"), "错误应含引擎名");
        }
        _ => panic!("expected NotImplemented error"),
    }
}

/// flush 返回 Ok。
#[test]
fn flush_returns_ok() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act + Assert
    assert!(core.flush().is_ok());
}

/// engine_name 返回配置的名称。
#[test]
fn engine_name_returns_configured() {
    // Arrange
    let core = HashMapCore::new("my-engine");

    // Act
    let name = core.engine_name();

    // Assert
    assert_eq!(name, "my-engine");
}

/// StorageCore 可作为 trait 对象动态分发（&dyn StorageCore 调用所有方法）。
#[test]
fn trait_object_dynamic_dispatch() {
    // Arrange
    let core: Box<dyn StorageCore> = Box::new(HashMapCore::new("dyn"));

    // Act — 通过 trait 对象调用各类方法
    core.put_raw(b"k", b"v").unwrap();
    let exists = core.exists_raw(b"k").unwrap();
    let got = core.get_raw(b"k").unwrap();
    let scan_err = core.scan_raw();
    core.delete_raw(b"k").unwrap();

    // Assert
    assert!(exists);
    assert_eq!(got, Some(b"v".to_vec()));
    assert!(scan_err.is_err(), "scan_raw 默认应返回 NotImplemented");
    assert!(core.get_raw(b"k").unwrap().is_none());
}

/// StorageCore 实现器满足 Send + Sync（trait 约束要求）。
#[test]
fn storage_core_is_send_sync() {
    // Arrange
    let core = HashMapCore::new("sync");

    // Act + Assert — 编译期验证 Send + Sync
    fn assert_send_sync<T: Send + Sync>(_: &T) {}
    assert_send_sync(&core);
}

/// 多个实现器可通过 Arc<dyn StorageCore> 共享（验证 Send + Sync 可跨线程）。
#[test]
fn storage_core_sync_via_shared_ref() {
    // Arrange
    let core: Arc<dyn StorageCore> = Arc::new(HashMapCore::new("arc"));

    // Act — 通过 Arc 共享引用调用
    core.put_raw(b"shared", b"data").unwrap();

    // Assert
    assert!(core.exists_raw(b"shared").unwrap());
}

/// 空 key 能被正确存储和读回。
#[test]
fn empty_key_roundtrip() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    core.put_raw(b"", b"empty-key-value").unwrap();

    // Assert
    assert_eq!(
        core.get_raw(b"").unwrap(),
        Some(b"empty-key-value".to_vec())
    );
    assert!(core.exists_raw(b"").unwrap());
}

/// 大 value（1KB）能被正确存储。
#[test]
fn large_value_roundtrip() {
    // Arrange
    let core = HashMapCore::new("mem");
    let big: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();

    // Act
    core.put_raw(b"big", &big).unwrap();

    // Assert
    assert_eq!(core.get_raw(b"big").unwrap(), Some(big));
}

