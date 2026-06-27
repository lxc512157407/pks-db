//! storage/core.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/core.rs（64 行）。
//! 覆盖 StorageCore trait 的全部默认方法 + 必须实现方法：
//! - **exists_raw**（默认实现）：Some→true / None→false / Err 传播
//! - **put_batch_raw**（默认实现）：空切片 / 多条目 / 中间失败短路
//! - **scan_raw**（默认实现）：NotImplemented + engine_name
//! - **scan_range_raw**（默认实现）：NotImplemented + engine_name
//! - **get_raw / put_raw / delete_raw / flush / engine_name**

use pks_db::error::{PksError, PksResult};
use pks_db::storage::core::StorageCore;
use proptest::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

// ====================================================================
// Mock 实现（线程安全：StorageCore 要求 Send + Sync）
// ====================================================================

/// 正常路径 Mock：内存 HashMap 后端。
struct MockCore {
    data: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    name: &'static str,
}

impl MockCore {
    fn new(name: &'static str) -> Self {
        Self {
            data: Mutex::new(HashMap::new()),
            name,
        }
    }
}

impl StorageCore for MockCore {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        Ok(self.data.lock().unwrap().get(key).cloned())
    }
    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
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

/// 错误路径 Mock：可控制 get/put 失败。
struct FailingCore {
    data: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    name: &'static str,
    fail_get: bool,
    /// put_raw 在第 N 次（0-based）调用时失败，None=永不失败。
    put_fail_at: Option<usize>,
    put_count: AtomicUsize,
}

impl FailingCore {
    fn new(name: &'static str) -> Self {
        Self {
            data: Mutex::new(HashMap::new()),
            name,
            fail_get: false,
            put_fail_at: None,
            put_count: AtomicUsize::new(0),
        }
    }
    fn with_fail_get(mut self, fail: bool) -> Self {
        self.fail_get = fail;
        self
    }
    fn with_put_fail_at(mut self, n: usize) -> Self {
        self.put_fail_at = Some(n);
        self
    }
}

impl StorageCore for FailingCore {
    fn get_raw(&self, _key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        if self.fail_get {
            return Err(PksError::StorageError("get failed".into()));
        }
        Ok(self.data.lock().unwrap().get(_key).cloned())
    }
    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        let count = self.put_count.load(Ordering::SeqCst);
        if let Some(fail_at) = self.put_fail_at {
            if count == fail_at {
                return Err(PksError::StorageError("put failed".into()));
            }
        }
        self.put_count.fetch_add(1, Ordering::SeqCst);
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
// exists_raw（默认实现）
// ====================================================================

/// get_raw 返回 Some → exists_raw 返回 true。
#[test]
fn exists_raw_some_returns_true() {
    let core = MockCore::new("mock");
    core.put_raw(b"k1", b"v1").unwrap();
    assert!(core.exists_raw(b"k1").unwrap());
}

/// get_raw 返回 None → exists_raw 返回 false。
#[test]
fn exists_raw_none_returns_false() {
    let core = MockCore::new("mock");
    assert!(!core.exists_raw(b"absent").unwrap());
}

/// get_raw 返回 Err → exists_raw 传播 Err。
#[test]
fn exists_raw_propagates_error() {
    let core = FailingCore::new("fail").with_fail_get(true);
    let result = core.exists_raw(b"k");
    assert!(result.is_err(), "exists_raw 应传播 get_raw 的错误");
}

// ====================================================================
// put_batch_raw（默认实现）
// ====================================================================

/// 空切片 → Ok(())。
#[test]
fn put_batch_raw_empty_returns_ok() {
    let core = MockCore::new("mock");
    core.put_batch_raw(&[]).unwrap();
    assert!(core.data.lock().unwrap().is_empty());
}

/// 多条目 → 全部写入成功。
#[test]
fn put_batch_raw_multiple_entries_all_written() {
    let core = MockCore::new("mock");
    let entries: [(&[u8], &[u8]); 3] = [(b"k1", b"v1"), (b"k2", b"v2"), (b"k3", b"v3")];
    core.put_batch_raw(&entries).unwrap();
    assert_eq!(core.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(core.get_raw(b"k2").unwrap(), Some(b"v2".to_vec()));
    assert_eq!(core.get_raw(b"k3").unwrap(), Some(b"v3".to_vec()));
}

/// 中间失败 → 短路传播 Err，之前已写入的不回滚。
#[test]
fn put_batch_raw_stops_on_error_no_rollback() {
    let core = FailingCore::new("fail").with_put_fail_at(1);
    let entries: [(&[u8], &[u8]); 3] = [(b"k1", b"v1"), (b"k2", b"v2"), (b"k3", b"v3")];
    let result = core.put_batch_raw(&entries);
    assert!(result.is_err(), "第 2 条失败应短路");
    // k1 在失败前已写入（默认实现不回滚）
    assert_eq!(core.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
    // k3 未写入（短路）
    assert_eq!(core.get_raw(b"k3").unwrap(), None);
}

/// 第一条就失败 → 全部未写入。
#[test]
fn put_batch_raw_first_entry_fails() {
    let core = FailingCore::new("fail").with_put_fail_at(0);
    let entries: [(&[u8], &[u8]); 2] = [(b"k1", b"v1"), (b"k2", b"v2")];
    assert!(core.put_batch_raw(&entries).is_err());
    assert!(core.data.lock().unwrap().is_empty());
}

// ====================================================================
// scan_raw（默认实现）
// ====================================================================

/// 默认返回 NotImplemented 错误。
#[test]
fn scan_raw_default_returns_not_implemented() {
    let core = MockCore::new("mock-engine");
    let result = core.scan_raw();
    match &result {
        Err(PksError::NotImplemented(msg)) => {
            assert!(msg.contains("mock-engine"), "错误应含引擎名：{}", msg);
        }
        _ => panic!("期望 NotImplemented，实际：{:?}", result),
    }
}

/// 错误消息包含方法名。
#[test]
fn scan_raw_error_mentions_method_name() {
    let core = MockCore::new("eng");
    if let Err(PksError::NotImplemented(msg)) = core.scan_raw() {
        assert!(msg.contains("scan_raw"), "错误应含方法名：{}", msg);
    } else {
        panic!("期望 NotImplemented");
    }
}

// ====================================================================
// scan_range_raw（默认实现）
// ====================================================================

/// 默认返回 NotImplemented 错误。
#[test]
fn scan_range_raw_default_returns_not_implemented() {
    let core = MockCore::new("range-engine");
    let result = core.scan_range_raw(b"a", b"z");
    match &result {
        Err(PksError::NotImplemented(msg)) => {
            assert!(msg.contains("range-engine"), "错误应含引擎名：{}", msg);
        }
        _ => panic!("期望 NotImplemented，实际：{:?}", result),
    }
}

/// 错误消息包含方法名。
#[test]
fn scan_range_raw_error_mentions_method_name() {
    let core = MockCore::new("eng");
    if let Err(PksError::NotImplemented(msg)) = core.scan_range_raw(b"a", b"z") {
        assert!(msg.contains("scan_range_raw"), "错误应含方法名：{}", msg);
    } else {
        panic!("期望 NotImplemented");
    }
}

// ====================================================================
// get_raw / put_raw / delete_raw / flush / engine_name
// ====================================================================

/// put 后 get 往返一致。
#[test]
fn put_then_get_roundtrip() {
    let core = MockCore::new("mock");
    core.put_raw(b"key", b"value").unwrap();
    assert_eq!(core.get_raw(b"key").unwrap(), Some(b"value".to_vec()));
}

/// put 覆盖旧值。
#[test]
fn put_overwrites_existing() {
    let core = MockCore::new("mock");
    core.put_raw(b"k", b"v1").unwrap();
    core.put_raw(b"k", b"v2").unwrap();
    assert_eq!(core.get_raw(b"k").unwrap(), Some(b"v2".to_vec()));
}

/// get 不存在的 key → None。
#[test]
fn get_missing_key_returns_none() {
    let core = MockCore::new("mock");
    assert_eq!(core.get_raw(b"nope").unwrap(), None);
}

/// delete 移除 key。
#[test]
fn delete_removes_key() {
    let core = MockCore::new("mock");
    core.put_raw(b"k", b"v").unwrap();
    core.delete_raw(b"k").unwrap();
    assert_eq!(core.get_raw(b"k").unwrap(), None);
}

/// delete 不存在的 key → Ok（幂等）。
#[test]
fn delete_missing_key_is_noop() {
    let core = MockCore::new("mock");
    core.delete_raw(b"absent").unwrap();
    assert!(core.data.lock().unwrap().is_empty());
}

/// 空值存储。
#[test]
fn put_empty_value_stored() {
    let core = MockCore::new("mock");
    core.put_raw(b"k", b"").unwrap();
    assert_eq!(core.get_raw(b"k").unwrap(), Some(b"".to_vec()));
    // exists_raw 对空值仍返回 true（Some([])）
    assert!(core.exists_raw(b"k").unwrap());
}

/// flush 返回 Ok。
#[test]
fn flush_returns_ok() {
    let core = MockCore::new("mock");
    assert!(core.flush().is_ok());
}

/// engine_name 返回构造时指定的名称。
#[test]
fn engine_name_returns_configured() {
    let core = MockCore::new("my-engine");
    assert_eq!(core.engine_name(), "my-engine");
}

// ====================================================================
// trait 对象动态分发 + Send/Sync
// ====================================================================

/// Box<dyn StorageCore> 动态分发各方法。
#[test]
fn trait_object_dynamic_dispatch() {
    let core: Box<dyn StorageCore> = Box::new(MockCore::new("dyn"));
    core.put_raw(b"k", b"v").unwrap();
    assert_eq!(core.get_raw(b"k").unwrap(), Some(b"v".to_vec()));
    assert!(core.exists_raw(b"k").unwrap());
    assert!(!core.exists_raw(b"x").unwrap());
    assert!(core.scan_raw().is_err());
    assert!(core.scan_range_raw(b"a", b"z").is_err());
    core.delete_raw(b"k").unwrap();
    assert_eq!(core.get_raw(b"k").unwrap(), None);
    assert_eq!(core.engine_name(), "dyn");
}

/// Send + Sync 约束编译时验证。
#[test]
fn storage_core_is_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<MockCore>();
    assert_send_sync::<Box<dyn StorageCore>>();
}

/// &dyn StorageCore 可跨线程共享（Sync 验证）。
#[test]
fn storage_core_sync_via_shared_ref() {
    let core = MockCore::new("shared");
    let r: &dyn StorageCore = &core;
    r.put_raw(b"k", b"v").unwrap();
    assert_eq!(r.get_raw(b"k").unwrap(), Some(b"v".to_vec()));
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：put_batch 后所有 key 都可 get 到对应 value。
    #[test]
    fn put_batch_all_keys_readable(
        kv_pairs in proptest::collection::vec(
            (any::<Vec<u8>>().prop_map(|v| if v.is_empty() { vec![1u8] } else { v }),
             any::<Vec<u8>>()),
            1..10
        )
    ) {
        let core = MockCore::new("prop");
        let entries: Vec<(&[u8], &[u8])> =
            kv_pairs.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
        core.put_batch_raw(&entries).unwrap();
        for (k, v) in &kv_pairs {
            prop_assert_eq!(core.get_raw(k).unwrap(), Some(v.clone()));
        }
    }

    /// 不变量：exists_raw 与 get_raw.is_some() 始终一致。
    #[test]
    fn exists_consistent_with_get(
        ops in proptest::collection::vec(
            (any::<bool>(), any::<Vec<u8>>().prop_map(|v| if v.is_empty() { vec![42u8] } else { v })),
            1..20
        )
    ) {
        let core = MockCore::new("prop");
        for (is_put, key) in &ops {
            if *is_put {
                core.put_raw(key, b"x").unwrap();
            } else {
                core.delete_raw(key).unwrap();
            }
            let got = core.get_raw(key).unwrap().is_some();
            let exists = core.exists_raw(key).unwrap();
            prop_assert_eq!(got, exists, "exists_raw 与 get_raw 不一致");
        }
    }
}
