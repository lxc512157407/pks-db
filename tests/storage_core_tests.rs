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
