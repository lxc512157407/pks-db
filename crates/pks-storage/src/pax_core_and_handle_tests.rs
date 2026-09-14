//! pax_backend/core.rs（PaxCore KV 适配器）+ table/handle.rs（TableHandle 组合根）补测

mod pax_core_kv_tests {
    use pks_bitcask::core::StorageCore;
    use crate::pax_backend::core::PaxCore;

    #[test]
    fn put_get_delete_exists_cycle() {
        let core = PaxCore::new();
        assert!(!core.exists_raw(b"k1").unwrap());
        core.put_raw(b"k1", b"v1").unwrap();
        assert!(core.exists_raw(b"k1").unwrap());
        assert_eq!(core.get_raw(b"k1").unwrap().as_deref(), Some(&b"v1"[..]));
        core.delete_raw(b"k1").unwrap();
        assert!(!core.exists_raw(b"k1").unwrap());
        assert!(core.get_raw(b"k1").unwrap().is_none());
        // 幂等删除
        core.delete_raw(b"k1").unwrap();
    }

    #[test]
    fn overwrite_and_scan() {
        let core = PaxCore::default();
        core.put_raw(b"k1", b"old").unwrap();
        core.put_raw(b"k1", b"new").unwrap();
        assert_eq!(core.get_raw(b"k1").unwrap().as_deref(), Some(&b"new"[..]));
        core.put_raw(b"k2", b"v2").unwrap();
        let scan = core.scan_raw().unwrap();
        assert_eq!(scan.len(), 2);
    }

    #[test]
    fn flush_noop_and_engine_name() {
        let core = PaxCore::new();
        assert!(core.flush().is_ok());
        assert_eq!(core.engine_name(), "pax_core");
    }
}

mod table_handle_tests {
    use crate::table::handle::TableHandle;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use crate::table::{StatsCollector, TableStats};
    use std::sync::Arc;

    struct NoopStats;
    impl StatsCollector for NoopStats {
        fn record_read(&self) {}
        fn record_write(&self) {}
        fn snapshot(&self) -> TableStats {
            TableStats::default()
        }
    }

    fn memory_backend() -> Arc<dyn StorageBackend> {
        Arc::new(crate::pax_backend::PaxBackend::new())
    }

    fn handle() -> TableHandle {
        let entity = EntityDef {
            table_name: "th_t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        TableHandle::new(entity, memory_backend(), vec![], Arc::new(NoopStats))
    }

    #[test]
    fn accessors() {
        let h = handle();
        assert_eq!(h.table_name(), "th_t");
        assert_eq!(h.index_count(), 0);
        let _ = h.stats();
    }

    #[test]
    fn insert_get_roundtrip() {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        use pks_common::storage_backend::StorageBackend;
        use pks_common::value::CompactValue;

        let entity = EntityDef {
            table_name: "th_t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let storage = memory_backend();
        storage.create_table(&entity).unwrap();
        let h = TableHandle::new(entity, storage, vec![], Arc::new(NoopStats));

        h.insert_binary(1, &[CompactValue::I64(1)]).unwrap();
        let row = h.get(1).unwrap().expect("应读到");
        assert_eq!(row.key, 1);
        assert!(h.get(999).unwrap().is_none());
    }
}
