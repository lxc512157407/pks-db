//! engine/open.rs 崩溃恢复路径补测：重开后命名空间/数据/删除 全部恢复

mod open_recovery_tests {
    use crate::bitcask::engine::PksEngine;

    /// 重启恢复：写入→flush→重开→数据可见
    #[test]
    fn reopen_recovers_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");

        {
            let e = PksEngine::open(&path).unwrap();
            e.create_namespace("rec_ns").unwrap();
            for i in 0i64..5 {
                e.insert("rec_ns", &i.to_le_bytes(), format!("r{}", i).as_bytes())
                    .unwrap();
            }
            e.flush().unwrap();
        }

        let e2 = PksEngine::open(&path).unwrap();
        for i in 0..5i64 {
            let v = e2.get("rec_ns", &i.to_le_bytes()).unwrap();
            assert_eq!(v, Some(format!("r{}", i).into_bytes()), "key {} 应恢复", i);
        }
    }

    /// 重启恢复：删除操作持久——删掉的 key 重开后不可见
    #[test]
    fn reopen_respects_removes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");

        {
            let e = PksEngine::open(&path).unwrap();
            e.create_namespace("del_ns").unwrap();
            e.insert("del_ns", &1i64.to_le_bytes(), b"keep").unwrap();
            e.insert("del_ns", &2i64.to_le_bytes(), b"drop").unwrap();
            e.flush().unwrap();
            e.remove("del_ns", &2i64.to_le_bytes()).unwrap();
            e.flush().unwrap();
        }

        let e2 = PksEngine::open(&path).unwrap();
        assert_eq!(
            e2.get("del_ns", &1i64.to_le_bytes()).unwrap(),
            Some(b"keep".to_vec()),
            "保留 key 应恢复"
        );
        assert_eq!(
            e2.get("del_ns", &2i64.to_le_bytes()).unwrap(),
            None,
            "删除 key 重开后不可见"
        );
    }

    /// 重启恢复：覆盖写取 LWW（同 key 后值覆盖前值）
    #[test]
    fn reopen_last_write_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");

        {
            let e = PksEngine::open(&path).unwrap();
            e.create_namespace("lww").unwrap();
            e.insert("lww", &9i64.to_le_bytes(), b"old").unwrap();
            e.flush().unwrap();
            e.insert("lww", &9i64.to_le_bytes(), b"new").unwrap();
            e.flush().unwrap();
        }

        let e2 = PksEngine::open(&path).unwrap();
        assert_eq!(
            e2.get("lww", &9i64.to_le_bytes()).unwrap(),
            Some(b"new".to_vec()),
            "覆盖写后重开应取新值"
        );
    }

    /// open_with_policy：WriteThrough 策略打开后写读正常
    #[test]
    fn open_with_policy_writethrough() {
        use crate::bitcask::journal::SyncPolicy;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pks");
        let e =
            PksEngine::open_with_policy(&path, SyncPolicy::WriteThrough).unwrap();
        e.create_namespace("wt_ns").unwrap();
        e.insert("wt_ns", &1i64.to_le_bytes(), b"w").unwrap();
        assert_eq!(e.get("wt_ns", &1i64.to_le_bytes()).unwrap(), Some(b"w".to_vec()));
    }

    /// open_memory：内存引擎建 ns 写读正常（无磁盘路径）
    #[test]
    fn open_memory_basic_ops() {
        let e = PksEngine::open_memory().unwrap();
        e.create_namespace("mem").unwrap();
        e.insert("mem", &1i64.to_le_bytes(), b"m").unwrap();
        assert_eq!(e.get("mem", &1i64.to_le_bytes()).unwrap(), Some(b"m".to_vec()));
    }
}
