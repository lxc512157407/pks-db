//! engine 层低覆盖模块补测：namespace.rs（LiveKeyShards/NamespaceRuntime）、
//! error.rs（EngineError 全变体）、field_query.rs（zone_map_candidates）

mod namespace_live_keys_tests {
    use crate::bitcask::engine::namespace::ShardedKeySet;

    #[test]
    fn insert_contains_remove_cycle() {
        let lk = ShardedKeySet::new();
        let k1 = b"key1".to_vec();
        assert!(!lk.contains(&k1));
        lk.insert(k1.clone());
        assert!(lk.contains(&k1));
        lk.remove(&k1);
        assert!(!lk.contains(&k1));
        // 重复 remove 无害
        lk.remove(&k1);
    }

    #[test]
    fn collect_all_and_clear_and_len() {
        let lk = ShardedKeySet::new();
        for i in 0..10 {
            lk.insert(format!("k{}", i).into_bytes());
        }
        assert_eq!(lk.len(), 10);
        let mut keys = lk.collect_all();
        keys.sort();
        assert_eq!(keys.len(), 10);
        lk.clear();
        assert_eq!(lk.len(), 0);
        assert!(lk.collect_all().is_empty());
    }

    #[test]
    fn insert_batch_bulk() {
        let lk = ShardedKeySet::new();
        let keys: Vec<Vec<u8>> = (0..50).map(|i| format!("b{}", i).into_bytes()).collect();
        lk.insert_batch(keys.clone());
        assert_eq!(lk.len(), 50);
        for k in &keys {
            assert!(lk.contains(k));
        }
    }

    /// 同 key 重复 insert 不增加计数（HashSet 语义）
    #[test]
    fn duplicate_insert_idempotent() {
        let lk = ShardedKeySet::new();
        let k = b"dup".to_vec();
        lk.insert(k.clone());
        lk.insert(k.clone());
        lk.insert(k.clone());
        assert_eq!(lk.len(), 1);
    }
}

mod engine_error_tests {
    use crate::bitcask::engine::error::EngineError;
    use std::error::Error;

    #[test]
    fn display_all_variants() {
        let io_err = EngineError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            "disk fail",
        ));
        assert!(format!("{}", io_err).contains("disk fail"));

        let corrupted = EngineError::Corrupted {
            offset: 42,
            reason: "bad magic".into(),
        };
        assert!(format!("{}", corrupted).contains("offset 42"));
        assert!(format!("{}", corrupted).contains("bad magic"));

        assert!(format!("{}", EngineError::InvalidConfig("x".into())).contains("invalid config"));
        assert!(format!("{}", EngineError::NamespaceNotFound("ns".into())).contains("ns"));
        assert!(format!("{}", EngineError::NamespaceExists("ns".into())).contains("already exists"));
        assert_eq!(
            format!("{}", EngineError::NamespaceIdExhausted),
            "namespace id exhausted"
        );
        assert_eq!(format!("{}", EngineError::KeyNotFound), "key not found");
    }

    /// source 链：Io 变体保留底层 io::Error，其余 None
    #[test]
    fn source_chain_io_only() {
        let io_err = EngineError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            "root cause",
        ));
        let src = io_err.source().expect("Io 应有 source");
        assert!(format!("{}", src).contains("root cause"));

        assert!(EngineError::KeyNotFound.source().is_none());
        assert!(EngineError::NamespaceIdExhausted.source().is_none());
    }

    /// From<io::Error> 转换
    #[test]
    fn from_io_error() {
        let e: EngineError = std::io::Error::new(std::io::ErrorKind::Other, "x").into();
        assert!(matches!(e, EngineError::Io(_)));
    }

    /// From<EngineError> for PksError 正向（Box 保留 source 链）；
    /// 反向 From<PksError> 一律转 Corrupted（error.rs:58-70 语义：storage 外错误
    /// 不映射回原变体）。
    #[test]
    fn pks_error_conversions() {
        let ee = EngineError::KeyNotFound;
        let pe: pks_common::error::PksError = ee.into();
        let back: EngineError = pe.into();
        assert!(
            matches!(back, EngineError::Corrupted { .. }),
            "反向 From 一律转 Corrupted（error.rs:58-70）"
        );
    }
}
