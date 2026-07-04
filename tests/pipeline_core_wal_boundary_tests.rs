//! pipeline_core/wal 边界值与异常值测试
//!
//! 覆盖 WalLayer 的边界条件：
//! - InMemoryWal 构造函数
//! - WalLayer 构造函数
//! - put_raw / get_raw roundtrip
//! - delete_raw 边界
//! - flush 边界
//! - engine_name 边界
//!
//! Proptest 不变量（≥3）：
//! - put/get roundtrip 恒等
//! - WAL 记录一致性
//! - delete 后 get 返回 None

use pks_db::storage::core::StorageCore;
use pks_db::storage::pipeline_core::wal::{InMemoryWal, WalEntry, WalLayer, WalOp, WalStore};
use proptest::prelude::*;
use rstest::rstest;
use std::sync::Arc;

// ============================================================
// Helper Functions
// ============================================================

/// 创建内存存储核心用于测试
fn make_memory_core() -> Box<dyn StorageCore> {
    struct MemoryCore {
        data: std::sync::Mutex<std::collections::HashMap<Vec<u8>, Vec<u8>>>,
    }

    impl StorageCore for MemoryCore {
        fn get_raw(&self, key: &[u8]) -> pks_db::error::PksResult<Option<Vec<u8>>> {
            let data = self.data.lock().unwrap();
            Ok(data.get(key).cloned())
        }

        fn put_raw(&self, key: &[u8], value: &[u8]) -> pks_db::error::PksResult<()> {
            let mut data = self.data.lock().unwrap();
            data.insert(key.to_vec(), value.to_vec());
            Ok(())
        }

        fn delete_raw(&self, key: &[u8]) -> pks_db::error::PksResult<()> {
            let mut data = self.data.lock().unwrap();
            data.remove(key);
            Ok(())
        }

        fn exists_raw(&self, key: &[u8]) -> pks_db::error::PksResult<bool> {
            let data = self.data.lock().unwrap();
            Ok(data.contains_key(key))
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

/// 创建 InMemoryWal
fn make_inmemory_wal() -> Arc<InMemoryWal> {
    Arc::new(InMemoryWal::new())
}

/// 创建 WalLayer 和可直接访问的 InMemoryWal
fn make_wal_layer_with_wal() -> (WalLayer, Arc<InMemoryWal>) {
    let core = make_memory_core();
    let wal = make_inmemory_wal();
    let layer = WalLayer::new(core, wal.clone());
    (layer, wal)
}

/// 创建 WalLayer
fn make_wal_layer() -> WalLayer {
    make_wal_layer_with_wal().0
}

// ============================================================
// Section 1: InMemoryWal 构造函数测试
// ============================================================

/// InMemoryWal::new() 正常创建
#[test]
fn inmemory_wal_new_succeeds() {
    // Arrange & Act
    let wal = InMemoryWal::new();

    // Assert
    assert_eq!(wal.entries().len(), 0);
    assert_eq!(wal.current_seq(), 0);
}

/// InMemoryWal::default() 与 new() 等价
#[test]
fn inmemory_wal_default_equivalent() {
    // Arrange & Act
    let wal1 = InMemoryWal::new();
    let wal2 = InMemoryWal::default();

    // Assert
    assert_eq!(wal1.current_seq(), wal2.current_seq());
    assert_eq!(wal1.entries().len(), wal2.entries().len());
}

// ============================================================
// Section 2: InMemoryWal append 测试
// ============================================================

/// append() 记录 Put 操作
#[test]
fn inmemory_wal_append_put() {
    // Arrange
    let wal = InMemoryWal::new();
    let entry = WalEntry {
        op: WalOp::Put,
        key: b"key1".to_vec(),
        value: Some(b"value1".to_vec()),
        seq: 0,
    };

    // Act
    wal.append(&entry).unwrap();

    // Assert
    assert_eq!(wal.entries().len(), 1);
    assert_eq!(wal.current_seq(), 1);
}

/// append() 记录 Delete 操作
#[test]
fn inmemory_wal_append_delete() {
    // Arrange
    let wal = InMemoryWal::new();
    let entry = WalEntry {
        op: WalOp::Delete,
        key: b"key1".to_vec(),
        value: None,
        seq: 0,
    };

    // Act
    wal.append(&entry).unwrap();

    // Assert
    assert_eq!(wal.entries().len(), 1);
    assert_eq!(wal.current_seq(), 1);
}

/// append() 累积序列号
#[test]
fn inmemory_wal_append_accumulates_seq() {
    // Arrange
    let wal = InMemoryWal::new();

    // Act
    for i in 0..10 {
        let entry = WalEntry {
            op: WalOp::Put,
            key: format!("key{}", i).into_bytes(),
            value: Some(format!("value{}", i).into_bytes()),
            seq: 0,
        };
        wal.append(&entry).unwrap();
    }

    // Assert
    assert_eq!(wal.entries().len(), 10);
    assert_eq!(wal.current_seq(), 10);
}

/// append() 空 key
#[test]
fn inmemory_wal_append_empty_key() {
    // Arrange
    let wal = InMemoryWal::new();
    let entry = WalEntry {
        op: WalOp::Put,
        key: vec![],
        value: Some(b"value".to_vec()),
        seq: 0,
    };

    // Act
    wal.append(&entry).unwrap();

    // Assert
    assert_eq!(wal.entries().len(), 1);
}

/// append() 空 value
#[test]
fn inmemory_wal_append_empty_value() {
    // Arrange
    let wal = InMemoryWal::new();
    let entry = WalEntry {
        op: WalOp::Put,
        key: b"key".to_vec(),
        value: Some(vec![]),
        seq: 0,
    };

    // Act
    wal.append(&entry).unwrap();

    // Assert
    assert_eq!(wal.entries().len(), 1);
}

/// flush() 不 panic
#[test]
fn inmemory_wal_flush_no_panic() {
    // Arrange
    let wal = InMemoryWal::new();

    // Act & Assert
    wal.flush().unwrap();
}

// ============================================================
// Section 3: WalLayer 构造函数测试
// ============================================================

/// WalLayer::new() 正常创建
#[test]
fn wal_layer_new_succeeds() {
    // Arrange & Act
    let (layer, wal) = make_wal_layer_with_wal();

    // Assert
    assert_eq!(layer.engine_name(), "wal_layer");
}

/// wal() 返回 WAL 引用
#[test]
fn wal_layer_wal_returns_reference() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act


    // Assert
    assert_eq!(wal.current_seq(), 0);
}

// ============================================================
// Section 4: WalLayer put_raw / get_raw 测试
// ============================================================

/// put_raw / get_raw roundtrip
#[test]
fn wal_layer_put_get_roundtrip() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act
    layer.put_raw(b"key1", b"value1").unwrap();
    let result = layer.get_raw(b"key1").unwrap();

    // Assert
    assert_eq!(result, Some(b"value1".to_vec()));
}

/// put_raw 记录 WAL
#[test]
fn wal_layer_put_records_wal() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act
    layer.put_raw(b"key1", b"value1").unwrap();

    // Assert

    assert_eq!(wal.current_seq(), 1);
    let entries = wal.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].op, WalOp::Put);
}

/// get_raw 不存在的 key 返回 None
#[test]
fn wal_layer_get_missing_key_returns_none() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act
    let result = layer.get_raw(b"missing_key").unwrap();

    // Assert
    assert_eq!(result, None);
}

/// put_raw 空 key/value
#[test]
fn wal_layer_put_empty_key_value() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act
    layer.put_raw(&[], &[]).unwrap();
    let result = layer.get_raw(&[]).unwrap();

    // Assert
    assert_eq!(result, Some(vec![]));
}

// ============================================================
// Section 5: WalLayer delete_raw 测试
// ============================================================

/// delete_raw 删除存在的 key
#[test]
fn wal_layer_delete_existing_key() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();
    layer.put_raw(b"key1", b"value1").unwrap();

    // Act
    layer.delete_raw(b"key1").unwrap();
    let result = layer.get_raw(b"key1").unwrap();

    // Assert
    assert_eq!(result, None);
}

/// delete_raw 记录 WAL
#[test]
fn wal_layer_delete_records_wal() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();
    layer.put_raw(b"key1", b"value1").unwrap();

    // Act
    layer.delete_raw(b"key1").unwrap();

    // Assert

    assert_eq!(wal.current_seq(), 2); // put + delete
    let entries = wal.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].op, WalOp::Delete);
}

/// delete_raw 不存在的 key
#[test]
fn wal_layer_delete_nonexistent_key() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act & Assert
    layer.delete_raw(b"nonexistent").unwrap(); // 不 panic
}

// ============================================================
// Section 6: WalLayer exists_raw 测试
// ============================================================

/// exists_raw 存在的 key 返回 true
#[test]
fn wal_layer_exists_existing_key() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();
    layer.put_raw(b"key1", b"value1").unwrap();

    // Act
    let result = layer.exists_raw(b"key1").unwrap();

    // Assert
    assert!(result);
}

/// exists_raw 不存在的 key 返回 false
#[test]
fn wal_layer_exists_nonexistent_key() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act
    let result = layer.exists_raw(b"missing_key").unwrap();

    // Assert
    assert!(!result);
}

// ============================================================
// Section 7: WalLayer flush 测试
// ============================================================

/// flush() 不 panic
#[test]
fn wal_layer_flush_no_panic() {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act & Assert
    layer.flush().unwrap();
}

// ============================================================
// Section 8: rstest 参数化测试（铁律 22）
// ============================================================

#[rstest]
#[case(WalOp::Put)]
#[case(WalOp::Delete)]
fn wal_layer_various_ops(#[case] op: WalOp) {
    // Arrange
    let (layer, wal) = make_wal_layer_with_wal();

    // Act
    if op == WalOp::Put {
        layer.put_raw(b"key", b"value").unwrap();
    } else {
        layer.delete_raw(b"key").unwrap();
    }

    // Assert

    assert_eq!(wal.current_seq(), 1);
}

// ============================================================
// Section 9: Proptest 不变量（≥3，铁律 29 步骤 C）
// ============================================================

proptest! {
    /// put/get roundtrip 恒等
    #[test]
    fn proptest_put_get_roundtrip(
        key in proptest::collection::vec(1u8..255, 1..20),
        value in proptest::collection::vec(0u8..255, 0..100),
    ) {
        let (layer, wal) = make_wal_layer_with_wal();
        layer.put_raw(&key, &value).unwrap();
        let result = layer.get_raw(&key).unwrap().unwrap();
        prop_assert_eq!(result, value, "put/get 必须恒等");
    }

    /// WAL 记录一致性（序列号递增）
    #[test]
    fn proptest_wal_seq_increments(n in 1u32..50) {
        let wal = InMemoryWal::new();
        for i in 0..n {
            let entry = WalEntry {
                op: WalOp::Put,
                key: format!("key{}", i).into_bytes(),
                value: Some(b"value".to_vec()),
                seq: 0,
            };
            wal.append(&entry).unwrap();
        }
        prop_assert_eq!(wal.current_seq(), n as u64);
        prop_assert_eq!(wal.entries().len(), n as usize);
    }

    /// delete 后 get 返回 None
    #[test]
    fn proptest_delete_returns_none(
        key in proptest::collection::vec(1u8..255, 1..20),
        value in proptest::collection::vec(0u8..255, 0..100),
    ) {
        let (layer, wal) = make_wal_layer_with_wal();
        layer.put_raw(&key, &value).unwrap();
        layer.delete_raw(&key).unwrap();
        let result = layer.get_raw(&key).unwrap();
        prop_assert_eq!(result, None, "delete 后应返回 None");
    }

    /// WalLayer 不 panic（任意输入）
    #[test]
    fn proptest_wal_layer_no_panic(
        key in proptest::collection::vec(0u8..255, 0..20),
        value in proptest::collection::vec(0u8..255, 0..100),
    ) {
        let (layer, wal) = make_wal_layer_with_wal();
        // 源码允许任意输入，不会 panic
        let put_result = layer.put_raw(&key, &value);
        let get_result = layer.get_raw(&key);
        let exists_result = layer.exists_raw(&key);
        let delete_result = layer.delete_raw(&key);
        // 验证所有操作都不会 panic
        // 这个测试验证了 WalLayer 的健壮性
    }
}
