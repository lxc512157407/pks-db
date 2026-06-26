/// 批量写入测试
///
/// 覆盖 insert_many 的各种场景
use pks_db::storage::bitcask::engine::PksEngine;

#[test]
fn test_batch_insert_basic() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("items").unwrap();

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
        .map(|i| {
            (
                format!("key-{}", i).into_bytes(),
                format!("value-{}", i).into_bytes(),
            )
        })
        .collect();

    engine.insert_many("items", &pairs).unwrap();

    assert_eq!(engine.count("items").unwrap(), 100);
    assert_eq!(
        engine.get("items", b"key-50").unwrap(),
        Some(b"value-50".to_vec())
    );
}

#[test]
fn test_batch_insert_overwrite() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("cache").unwrap();

    // 先写入初始值
    engine.insert("cache", b"k1", b"old1").unwrap();
    engine.insert("cache", b"k2", b"old2").unwrap();

    // 批量覆盖
    let pairs = vec![
        (b"k1".to_vec(), b"new1".to_vec()),
        (b"k2".to_vec(), b"new2".to_vec()),
    ];
    engine.insert_many("cache", &pairs).unwrap();

    assert_eq!(engine.get("cache", b"k1").unwrap(), Some(b"new1".to_vec()));
    assert_eq!(engine.get("cache", b"k2").unwrap(), Some(b"new2".to_vec()));
    // count 不增加（是覆盖不是新增）
    assert_eq!(engine.count("cache").unwrap(), 2);
}

#[test]
fn test_batch_insert_large() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("bulk").unwrap();

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..1000)
        .map(|i| {
            let key = format!("bulk-key-{:06}", i);
            let value = format!("bulk-value-{:06}", i);
            (key.into_bytes(), value.into_bytes())
        })
        .collect();

    engine.insert_many("bulk", &pairs).unwrap();
    assert_eq!(engine.count("bulk").unwrap(), 1000);

    // 随机抽查
    assert!(engine.get("bulk", b"bulk-key-000000").unwrap().is_some());
    assert!(engine.get("bulk", b"bulk-key-000999").unwrap().is_some());
    assert!(engine.get("bulk", b"bulk-key-000500").unwrap().is_some());
}
