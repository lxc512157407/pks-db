/// KV 分离（WiscKey）集成测试
///
/// 验证：
/// - 大 value（>=4KB）自动分离到 vLog
/// - 读取透明（上层无需感知分离）
/// - 小 value 仍然内联
/// - 混合大小 value 正确读写
/// - 批量插入大 value
/// - compact 后大 value 可正常读取
/// - 持久化恢复后大 value 可正常读取
/// - 更新大 value
/// - 删除大 value
use pks_db::storage::bitcask::PksEngine;

/// 生成指定大小的 value
fn make_value(size: usize, seed: u8) -> Vec<u8> {
    (0..size).map(|i| (seed.wrapping_add(i as u8))).collect()
}

#[test]
fn test_large_value_separation() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("blob").unwrap();

    // 写入 8KB value（>= 4KB 阈值，应被分离到 vLog）
    let big_value = make_value(8192, 0xAB);
    engine.insert("blob", b"big1", &big_value).unwrap();

    // 读回应一致
    let read_back = engine.get("blob", b"big1").unwrap().unwrap();
    assert_eq!(read_back, big_value);
    assert_eq!(read_back.len(), 8192);
}

#[test]
fn test_small_value_inline() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("small").unwrap();

    // 写入 100 字节 value（< 4KB 阈值，应内联）
    let small_value = make_value(100, 0xCD);
    engine.insert("small", b"s1", &small_value).unwrap();

    let read_back = engine.get("small", b"s1").unwrap().unwrap();
    assert_eq!(read_back, small_value);
}

#[test]
fn test_mixed_sizes() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("mixed").unwrap();

    // 混合大小：tiny / medium / exact threshold / large
    let tiny = make_value(10, 0x01);
    let medium = make_value(1024, 0x02);
    let exact = make_value(4096, 0x03); // 恰好等于阈值
    let large = make_value(8192, 0x04);
    let huge = make_value(65536, 0x05);

    engine.insert("mixed", b"tiny", &tiny).unwrap();
    engine.insert("mixed", b"medium", &medium).unwrap();
    engine.insert("mixed", b"exact", &exact).unwrap();
    engine.insert("mixed", b"large", &large).unwrap();
    engine.insert("mixed", b"huge", &huge).unwrap();

    assert_eq!(engine.get("mixed", b"tiny").unwrap().unwrap(), tiny);
    assert_eq!(engine.get("mixed", b"medium").unwrap().unwrap(), medium);
    assert_eq!(engine.get("mixed", b"exact").unwrap().unwrap(), exact);
    assert_eq!(engine.get("mixed", b"large").unwrap().unwrap(), large);
    assert_eq!(engine.get("mixed", b"huge").unwrap().unwrap(), huge);

    assert_eq!(engine.count("mixed").unwrap(), 5);
}

#[test]
fn test_batch_insert_large_values() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("batch").unwrap();

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..20)
        .map(|i| {
            (
                format!("big-key-{}", i).into_bytes(),
                make_value(5000 + i * 100, (i % 256) as u8),
            )
        })
        .collect();

    engine.insert_many("batch", &pairs).unwrap();

    assert_eq!(engine.count("batch").unwrap(), 20);

    for (i, (key, expected_value)) in pairs.iter().enumerate() {
        let read_back = engine.get("batch", key).unwrap().unwrap();
        assert_eq!(read_back, *expected_value, "mismatch at index {}", i);
    }
}

#[test]
fn test_update_large_value() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("update").unwrap();

    // 先写小 value
    engine
        .insert("update", b"key", &make_value(100, 0x01))
        .unwrap();
    assert_eq!(engine.get("update", b"key").unwrap().unwrap().len(), 100);

    // 更新为大 value
    let big = make_value(8192, 0x02);
    engine.insert("update", b"key", &big).unwrap();
    assert_eq!(engine.get("update", b"key").unwrap().unwrap(), big);

    // 再更新回小 value
    let small = make_value(50, 0x03);
    engine.insert("update", b"key", &small).unwrap();
    assert_eq!(engine.get("update", b"key").unwrap().unwrap(), small);

    // count 不变（同一个 key）
    assert_eq!(engine.count("update").unwrap(), 1);
}

#[test]
fn test_delete_large_value() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("del").unwrap();

    let big = make_value(10000, 0xAA);
    engine.insert("del", b"big", &big).unwrap();
    assert!(engine.get("del", b"big").unwrap().is_some());

    assert!(engine.remove("del", b"big").unwrap());
    assert!(engine.get("del", b"big").unwrap().is_none());
    assert_eq!(engine.count("del").unwrap(), 0);
}

#[test]
fn test_persistence_with_large_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vlog_test.pksdb");

    let big1 = make_value(8192, 0x11);
    let big2 = make_value(12000, 0x22);
    let small = make_value(100, 0x33);

    // 写入 + 刷盘
    {
        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("persist").unwrap();
        engine.insert("persist", b"big1", &big1).unwrap();
        engine.insert("persist", b"big2", &big2).unwrap();
        engine.insert("persist", b"small", &small).unwrap();
        engine.flush().unwrap();
    }

    // 重新打开并验证
    {
        let engine = PksEngine::open(&path).unwrap();
        assert_eq!(engine.get("persist", b"big1").unwrap().unwrap(), big1);
        assert_eq!(engine.get("persist", b"big2").unwrap().unwrap(), big2);
        assert_eq!(engine.get("persist", b"small").unwrap().unwrap(), small);
        assert_eq!(engine.count("persist").unwrap(), 3);
    }
}

#[test]
fn test_compact_with_large_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact_vlog.pksdb");

    let big_keep = make_value(8192, 0xAA);
    let big_update_old = make_value(6000, 0xBB);
    let big_update_new = make_value(7000, 0xCC);
    let big_delete = make_value(10000, 0xDD);

    {
        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("data").unwrap();

        engine.insert("data", b"keep", &big_keep).unwrap();
        engine.insert("data", b"update", &big_update_old).unwrap();
        engine.insert("data", b"delete", &big_delete).unwrap();
        // 更新
        engine.insert("data", b"update", &big_update_new).unwrap();
        // 删除
        engine.remove("data", b"delete").unwrap();
        engine.flush().unwrap();

        // compact
        engine.compact().unwrap();

        assert_eq!(engine.count("data").unwrap(), 2);
        assert_eq!(engine.get("data", b"keep").unwrap().unwrap(), big_keep);
        assert_eq!(
            engine.get("data", b"update").unwrap().unwrap(),
            big_update_new
        );
        assert!(engine.get("data", b"delete").unwrap().is_none());
    }

    // compact 后重新打开验证
    {
        let engine = PksEngine::open(&path).unwrap();
        assert_eq!(engine.get("data", b"keep").unwrap().unwrap(), big_keep);
        assert_eq!(
            engine.get("data", b"update").unwrap().unwrap(),
            big_update_new
        );
    }
}

#[test]
fn test_iter_with_large_values() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("iter").unwrap();

    let v1 = make_value(5000, 0x01);
    let v2 = make_value(100, 0x02);
    let v3 = make_value(20000, 0x03);

    engine.insert("iter", b"a", &v1).unwrap();
    engine.insert("iter", b"b", &v2).unwrap();
    engine.insert("iter", b"c", &v3).unwrap();

    let mut items = engine.iter("iter").unwrap();
    items.sort_by_key(|(k, _)| k.clone());

    assert_eq!(items.len(), 3);
    assert_eq!(items[0], (b"a".to_vec(), v1));
    assert_eq!(items[1], (b"b".to_vec(), v2));
    assert_eq!(items[2], (b"c".to_vec(), v3));
}
