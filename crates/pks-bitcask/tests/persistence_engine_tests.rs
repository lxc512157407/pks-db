//! 从 pks-storage src/ 迁移归位（PksEngine 实际在 pks-bitcask::bitcask::engine，
//! 原 pks-storage lib 挂载下无法编译——2026-08-28 定位修正）。
/// 持久化恢复测试
///
/// 覆盖写入→关闭→重新打开→验证数据完整性的场景


#[test]
fn test_persistence_basic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.pksdb");

    // 写入
    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        engine.create_namespace("data").unwrap();
        engine.insert("data", b"hello", b"world").unwrap();
        engine.flush().unwrap();
    }

    // 重新打开并验证
    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        assert_eq!(
            engine.get("data", b"hello").unwrap(),
            Some(b"world".to_vec())
        );
    }
}

#[test]
fn test_persistence_multiple_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi.pksdb");

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        engine.create_namespace("store").unwrap();
        for i in 0..50 {
            let key = format!("key-{}", i);
            let value = format!("value-{}", i);
            engine
                .insert("store", key.as_bytes(), value.as_bytes())
                .unwrap();
        }
        engine.flush().unwrap();
    }

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        assert_eq!(engine.count("store").unwrap(), 50);
        assert_eq!(
            engine.get("store", b"key-25").unwrap(),
            Some(b"value-25".to_vec())
        );
    }
}

#[test]
fn test_persistence_after_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("delete.pksdb");

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        engine.create_namespace("data").unwrap();
        engine.insert("data", b"keep", b"v1").unwrap();
        engine.insert("data", b"remove", b"v2").unwrap();
        engine.remove("data", b"remove").unwrap();
        engine.flush().unwrap();
    }

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        assert_eq!(engine.get("data", b"keep").unwrap(), Some(b"v1".to_vec()));
        assert_eq!(engine.get("data", b"remove").unwrap(), None);
        assert_eq!(engine.count("data").unwrap(), 1);
    }
}

#[test]
fn test_persistence_after_update() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("update.pksdb");

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        engine.create_namespace("data").unwrap();
        engine.insert("data", b"key", b"old").unwrap();
        engine.insert("data", b"key", b"new").unwrap();
        engine.flush().unwrap();
    }

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        // 恢复后应该只看到最新版本
        assert_eq!(engine.get("data", b"key").unwrap(), Some(b"new".to_vec()));
        assert_eq!(engine.count("data").unwrap(), 1);
    }
}

#[test]
fn test_persistence_multiple_namespaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ns.pksdb");

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        engine.create_namespace("ns_a").unwrap();
        engine.create_namespace("ns_b").unwrap();
        engine.insert("ns_a", b"x", b"a_val").unwrap();
        engine.insert("ns_b", b"x", b"b_val").unwrap();
        engine.flush().unwrap();
    }

    {
        let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();
        assert_eq!(engine.get("ns_a", b"x").unwrap(), Some(b"a_val".to_vec()));
        assert_eq!(engine.get("ns_b", b"x").unwrap(), Some(b"b_val".to_vec()));
    }
}
