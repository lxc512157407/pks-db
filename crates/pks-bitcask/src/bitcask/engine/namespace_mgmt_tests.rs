//! engine/namespace_mgmt.rs 补测（45%→）：命名空间生命周期全路径

mod namespace_mgmt_tests {
    use crate::bitcask::engine::PksEngine;

    fn engine() -> PksEngine {
        let dir = tempfile::tempdir().unwrap();
        PksEngine::open(&dir.path().join("pks")).unwrap()
    }

    /// 重复创建同名 ns → NamespaceExists
    #[test]
    fn duplicate_create_rejected() {
        let e = engine();
        e.create_namespace("dup").unwrap();
        let err = e.create_namespace("dup").unwrap_err();
        assert!(format!("{:?}", err).contains("NamespaceExists"));
    }

    /// namespace_id / namespace_name 双向查询
    #[test]
    fn id_name_bidirectional() {
        let e = engine();
        e.create_namespace("alpha").unwrap();
        e.create_namespace("beta").unwrap();
        let id_a = e.namespace_id("alpha").unwrap();
        assert_eq!(e.namespace_name(id_a).unwrap(), "alpha");
        assert!(e.namespace_id("ghost").is_err());
        assert!(e.namespace_name(9999).is_err());
    }

    /// namespace_names 列出全部
    #[test]
    fn list_all_names() {
        let e = engine();
        e.create_namespace("n1").unwrap();
        e.create_namespace("n2").unwrap();
        let mut names = e.namespace_names();
        names.sort();
        assert!(names.contains(&"n1".to_string()));
        assert!(names.contains(&"n2".to_string()));
        assert_eq!(names.len(), 2);
    }

    /// create_namespace_with_index：带索引字段创建
    #[test]
    fn create_with_indexed_fields() {
        let e = engine();
        e.create_namespace_with_index("idx_ns", &["f1".to_string(), "f2".to_string()])
            .unwrap();
        // 建成后可正常读写
        e.insert("idx_ns", &1i64.to_le_bytes(), b"v").unwrap();
        assert_eq!(e.get("idx_ns", &1i64.to_le_bytes()).unwrap(), Some(b"v".to_vec()));
    }

    /// 重启后 ns 注册表恢复（namespace frame replay）
    #[test]
    fn namespaces_recover_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");
        {
            let e = PksEngine::open(&path).unwrap();
            e.create_namespace("persist_ns").unwrap();
            e.insert("persist_ns", &1i64.to_le_bytes(), b"v").unwrap();
            e.flush().unwrap();
        }
        let e2 = PksEngine::open(&path).unwrap();
        assert_eq!(
            e2.get("persist_ns", &1i64.to_le_bytes()).unwrap(),
            Some(b"v".to_vec()),
            "ns 恢复后数据可读"
        );
        assert!(e2.namespace_names().contains(&"persist_ns".to_string()));
    }
}
