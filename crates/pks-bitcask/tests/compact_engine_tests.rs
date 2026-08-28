//! 从 pks-storage src/ 迁移归位（PksEngine 实际在 pks-bitcask::bitcask::engine，
//! 原 pks-storage lib 挂载下无法编译——2026-08-28 定位修正）。
/// 压缩测试
///
/// 覆盖 compact 后数据完整性、tombstone 清理、空间回收
/// 注意：compact 需要持久化引擎（内存模式不支持文件 swap）


#[test]
fn test_compact_preserves_live_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact1.pksdb");
    let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();

    engine.create_namespace("data").unwrap();
    engine.insert("data", b"keep1", b"v1").unwrap();
    engine.insert("data", b"keep2", b"v2").unwrap();
    engine.insert("data", b"delete_me", b"v3").unwrap();
    engine.remove("data", b"delete_me").unwrap();

    engine.compact().unwrap();

    // 存活数据完整
    assert_eq!(engine.get("data", b"keep1").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(engine.get("data", b"keep2").unwrap(), Some(b"v2".to_vec()));
    // 已删除数据不可见
    assert_eq!(engine.get("data", b"delete_me").unwrap(), None);
    assert_eq!(engine.count("data").unwrap(), 2);
}

#[test]
fn test_compact_after_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact2.pksdb");
    let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();

    engine.create_namespace("counter").unwrap();

    // 多次更新同一个 key，产生多条旧记录
    for i in 0..10 {
        engine
            .insert("counter", b"score", format!("v{}", i).as_bytes())
            .unwrap();
    }

    assert_eq!(
        engine.get("counter", b"score").unwrap(),
        Some(b"v9".to_vec())
    );

    engine.compact().unwrap();

    // compact 后只保留最新版本
    assert_eq!(
        engine.get("counter", b"score").unwrap(),
        Some(b"v9".to_vec())
    );
    assert_eq!(engine.count("counter").unwrap(), 1);
}

#[test]
fn test_compact_multiple_namespaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact3.pksdb");
    let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();

    engine.create_namespace("ns1").unwrap();
    engine.create_namespace("ns2").unwrap();

    engine.insert("ns1", b"a", b"1").unwrap();
    engine.insert("ns2", b"b", b"2").unwrap();
    engine.remove("ns1", b"a").unwrap();

    engine.compact().unwrap();

    assert_eq!(engine.get("ns1", b"a").unwrap(), None);
    assert_eq!(engine.get("ns2", b"b").unwrap(), Some(b"2".to_vec()));
    assert_eq!(engine.count("ns1").unwrap(), 0);
    assert_eq!(engine.count("ns2").unwrap(), 1);
}

#[test]
fn test_compact_then_insert() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact4.pksdb");
    let engine = pks_bitcask::bitcask::engine::PksEngine::open(&path).unwrap();

    engine.create_namespace("test").unwrap();
    engine.insert("test", b"k1", b"v1").unwrap();
    engine.compact().unwrap();

    // compact 后仍可正常写入
    engine.insert("test", b"k2", b"v2").unwrap();
    assert_eq!(engine.get("test", b"k1").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(engine.get("test", b"k2").unwrap(), Some(b"v2".to_vec()));
}
