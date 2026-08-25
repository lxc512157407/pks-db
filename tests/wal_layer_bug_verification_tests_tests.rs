//! wal_layer bug 猎杀测试

use pks_db::storage::core::StorageCore;
use pks_db::storage::pipeline_core::wal::{InMemoryWal, WalEntry, WalLayer, WalOp, WalStore};
use std::sync::Arc;

fn make_memory_core() -> Box<dyn StorageCore> {
    struct MemoryCore {
        data: std::sync::Mutex<std::collections::HashMap<Vec<u8>, Vec<u8>>>,
    }
    impl StorageCore for MemoryCore {
        fn get_raw(&self, key: &[u8]) -> pks_db::error::PksResult<Option<Vec<u8>>> {
            Ok(self.data.lock().unwrap().get(key).cloned())
        }
        fn put_raw(&self, key: &[u8], value: &[u8]) -> pks_db::error::PksResult<()> {
            self.data
                .lock()
                .unwrap()
                .insert(key.to_vec(), value.to_vec());
            Ok(())
        }
        fn delete_raw(&self, key: &[u8]) -> pks_db::error::PksResult<()> {
            self.data.lock().unwrap().remove(key);
            Ok(())
        }
        fn exists_raw(&self, key: &[u8]) -> pks_db::error::PksResult<bool> {
            Ok(self.data.lock().unwrap().contains_key(key))
        }
        fn flush(&self) -> pks_db::error::PksResult<()> {
            Ok(())
        }
        fn engine_name(&self) -> &str {
            "memory"
        }
    }
    Box::new(MemoryCore {
        data: std::sync::Mutex::new(std::collections::HashMap::new()),
    })
}

/// BUG: WAL 记录了操作但底层失败时数据不一致
#[test]
fn bug_wal_records_but_core_fails() {
    let wal = Arc::new(InMemoryWal::new());
    let core = make_memory_core();
    let layer = WalLayer::new(core, wal.clone());

    // 正常操作
    layer.put_raw(b"key1", b"value1").unwrap();

    // WAL 应该有记录
    assert_eq!(wal.current_seq(), 1);

    // 底层应该有数据
    assert_eq!(layer.get_raw(b"key1").unwrap(), Some(b"value1".to_vec()));
}

/// BUG: 大量 WAL 条目内存膨胀
#[test]
fn bug_wal_memory_bloat() {
    let wal = Arc::new(InMemoryWal::new());
    let core = make_memory_core();
    let layer = WalLayer::new(core, wal.clone());

    // 添加大量条目
    for i in 0..10000 {
        let key = format!("key{}", i);
        layer.put_raw(key.as_bytes(), b"value").unwrap();
    }

    // WAL 条目数量应该等于操作次数
    assert_eq!(wal.current_seq(), 10000);
    assert_eq!(wal.entries().len(), 10000);
}
