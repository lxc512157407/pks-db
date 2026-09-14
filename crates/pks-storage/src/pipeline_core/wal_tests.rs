//! pipeline_core/wal.rs 补测（83 行 0%→主路径）：InMemoryWal 序号语义 + WalLayer 洋葱

mod pipeline_wal_tests {
    use crate::pipeline_core::wal::{InMemoryWal, WalEntry, WalLayer, WalOp, WalStore};
    use pks_bitcask::core::StorageCore;

    fn entry(op: WalOp, key: &[u8]) -> WalEntry {
        WalEntry {
            op,
            key: key.to_vec(),
            value: if matches!(op, WalOp::Put) {
                Some(b"v".to_vec())
            } else {
                None
            },
            seq: 0,
        }
    }

    #[test]
    fn in_memory_wal_seq_assignment() {
        let wal = InMemoryWal::new();
        assert_eq!(wal.current_seq(), 0);
        wal.append(&entry(WalOp::Put, b"k1")).unwrap();
        wal.append(&entry(WalOp::Put, b"k2")).unwrap();
        wal.append(&entry(WalOp::Delete, b"k1")).unwrap();
        assert_eq!(wal.current_seq(), 3);
        let all = wal.entries();
        assert_eq!(all.len(), 3);
        // append 时分配递增 seq（调用方 seq=0 被覆写）
        assert_eq!(all[0].seq, 1);
        assert_eq!(all[2].seq, 3);
        assert!(matches!(all[2].op, WalOp::Delete));
    }

    #[test]
    fn flush_noop_ok() {
        let wal = InMemoryWal::new();
        assert!(wal.flush().is_ok());
    }

    /// WalLayer：写入前记 WAL（洋葱序）
    #[test]
    fn wal_layer_records_before_inner_write() {
        let inner = crate::pax_backend::core::PaxCore::new();
        let wal = std::sync::Arc::new(InMemoryWal::new());
        let layer = WalLayer::new(Box::new(inner), wal.clone());

        layer.put_raw(b"key1", b"val1").unwrap();
        layer.delete_raw(b"key1").unwrap();

        let logged = wal.entries();
        assert_eq!(logged.len(), 2, "两次写各记一条");
        assert!(matches!(logged[0].op, WalOp::Put));
        assert!(matches!(logged[1].op, WalOp::Delete));
        // 内层生效（delete 后不可见）
        assert!(!layer.exists_raw(b"key1").unwrap());
    }

    #[test]
    fn wal_layer_read_passthrough() {
        let inner = crate::pax_backend::core::PaxCore::new();
        let wal = std::sync::Arc::new(InMemoryWal::new());
        let layer = WalLayer::new(Box::new(inner), wal.clone());
        layer.put_raw(b"k", b"v").unwrap();
        assert_eq!(layer.get_raw(b"k").unwrap().as_deref(), Some(&b"v"[..]));
        // wal() 访问器返回同一 Arc
        // wal() 是 trait 对象——cast 不便，改由外部 Arc 直接验证（上方 logged 已覆盖）
        assert_eq!(wal.current_seq(), 1);
    }
}
