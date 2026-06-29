//! storage::core 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/core.rs（StorageCore trait — 裸读写接口）
//! 覆盖全部 trait 方法（含 4 个默认实现）：
//! - get_raw / put_raw / delete_raw（必需方法）
//! - exists_raw（默认：基于 get_raw）
//! - put_batch_raw（默认：逐条 put_raw）
//! - scan_raw（默认：返回 NotImplemented）
//! - scan_range_raw（默认：返回 NotImplemented）
//! - flush / engine_name（必需）
//!
//! 设计：构建一个最小内存实现器 HashMapCore，通过 public API 触发所有默认方法。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pks_db::error::{PksError, PksResult};
use pks_db::storage::core::StorageCore;

// ====================================================================
// 测试用内存实现器（通过 public API 测试 trait 默认方法）
// ====================================================================

/// 基于 HashMap 的内存 StorageCore 实现，支持注入失败以测试错误路径。
struct HashMapCore {
    data: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    name: &'static str,
    /// 注入失败：put/delete/get 命中此前返回 Err
    fail_on_key: Mutex<Option<Vec<u8>>>,
}

impl HashMapCore {
    fn new(name: &'static str) -> Self {
        Self {
            data: Mutex::new(HashMap::new()),
            name,
            fail_on_key: Mutex::new(None),
        }
    }

    fn with_failure(name: &'static str, fail_key: Vec<u8>) -> Self {
        Self {
            data: Mutex::new(HashMap::new()),
            name,
            fail_on_key: Mutex::new(Some(fail_key)),
        }
    }

    fn is_fail_key(&self, key: &[u8]) -> bool {
        self.fail_on_key
            .lock()
            .unwrap()
            .as_ref()
            .map(|k| k.as_slice() == key)
            .unwrap_or(false)
    }
}

impl StorageCore for HashMapCore {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        Ok(self.data.lock().unwrap().get(key).cloned())
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        if self.is_fail_key(key) {
            return Err(PksError::NotImplemented(format!(
                "{}: put_raw injected failure",
                self.engine_name()
            )));
        }
        self.data
            .lock()
            .unwrap()
            .insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        self.data.lock().unwrap().remove(key);
        Ok(())
    }

    fn flush(&self) -> PksResult<()> {
        Ok(())
    }

    fn engine_name(&self) -> &str {
        self.name
    }
}

// ====================================================================
// get_raw / put_raw / delete_raw
// ====================================================================

/// put 后 get 往返：写入的值能正确读回。
#[test]
fn put_then_get_roundtrip() {
    // Arrange
    let core = HashMapCore::new("mem");

    // Act
    core.put_raw(b"k1", b"v1").unwrap();

    // Assert
    let got = core.get_raw(b"k1").unwrap();
    assert_eq!(got, Some(b"v1".to_vec()));
}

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

// ====================================================================
// exists_raw（默认实现：基于 get_raw）
// ====================================================================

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

// ====================================================================
// put_batch_raw（默认实现：逐条 put_raw）
// ====================================================================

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

// ====================================================================
// scan_raw / scan_range_raw（默认实现：返回 NotImplemented）
// ====================================================================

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
            assert!(msg.contains("mem"), "错误应含引擎名，实际: {msg}");
        }
        other => panic!("应为 NotImplemented，实际 {:?}", other),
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
                "错误应提及 scan_range_raw，实际: {msg}"
            );
        }
        other => panic!("应为 NotImplemented，实际 {:?}", other),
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
        other => panic!("应为 NotImplemented，实际 {:?}", other),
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
        other => panic!("应为 NotImplemented，实际 {:?}", other),
    }
}

// ====================================================================
// flush / engine_name
// ====================================================================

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

// ====================================================================
// trait 对象动态分发（dyn StorageCore）— 验证 trait object 安全
// ====================================================================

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

// ====================================================================
// Send + Sync 约束（trait 声明 Send + Sync）
// ====================================================================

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

// ====================================================================
// 边界：空 key / 大 value
// ====================================================================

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

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：put 后 exists 恒为 true，delete 后 exists 恒为 false。
    #[test]
    fn put_then_exists_true_delete_then_false(
        key_bytes in prop::collection::vec(any::<u8>(), 1..16),
        val_bytes in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        // Arrange
        let core = HashMapCore::new("prop");

        // Act — put
        core.put_raw(&key_bytes, &val_bytes).unwrap();

        // Assert — put 后存在
        prop_assert!(core.exists_raw(&key_bytes).unwrap(), "put 后应存在");

        // Act — delete
        core.delete_raw(&key_bytes).unwrap();

        // Assert — delete 后不存在
        prop_assert!(!core.exists_raw(&key_bytes).unwrap(), "delete 后应不存在");
    }

    /// 不变量：put_batch 后所有 key 都可读且值正确。
    #[test]
    fn put_batch_all_readable(
        pairs in prop::collection::vec(
            (prop::collection::vec(any::<u8>(), 1..8), prop::collection::vec(any::<u8>(), 0..32)),
            1..6
        ),
    ) {
        // Arrange
        let core = HashMapCore::new("prop");
        let entries: Vec<(Vec<u8>, Vec<u8>)> = pairs;
        let refs: Vec<(&[u8], &[u8])> = entries.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();

        // Act
        core.put_batch_raw(&refs).unwrap();

        // Assert — 所有 key 可读且值正确
        for (k, v) in &entries {
            prop_assert_eq!(core.get_raw(k).unwrap(), Some(v.clone()));
        }
    }
}
