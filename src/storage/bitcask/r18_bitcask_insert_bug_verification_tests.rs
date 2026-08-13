//! ROUND-18 深度 Bug 猎杀：bitcask/engine/insert.rs 不变性测试
//!
//! 不变量视角：insert 路径必须维持主键索引、record_count 之间的一致性。
//! 覆盖插入后可读性、覆盖语义、VLog 分离、边界条件。仅使用公开 API。
//!
//! 注意：使用 open_memory() 而非文件存储以保证测试隔离性和速度。

use crate::storage::bitcask::engine::PksEngine;

/// 创建内存测试引擎（无文件 I/O，测试隔离性好）
fn setup_test_engine() -> PksEngine {
    PksEngine::open_memory().unwrap()
}

#[test]
fn insert_returns_readable_offset() {
    // 不变量：insert 返回的 offset 必须能通过 get() 读回相同数据
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let key = b"test_key";
    let value = b"test_value";
    let offset = engine.insert("test", key, value).unwrap();

    let read_back = engine.get("test", key).unwrap();
    assert_eq!(
        read_back,
        Some(value.to_vec()),
        "insert 后 get() 应返回相同值"
    );
    assert!(offset > 0, "offset 应为正数");
}

#[test]
fn insert_increments_record_count() {
    // 不变量：insert 后 record_count +1
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let initial_count = engine.count("test").unwrap();

    engine.insert("test", b"key1", b"value1").unwrap();

    let new_count = engine.count("test").unwrap();
    assert_eq!(new_count, initial_count + 1, "record_count 应增加 1");
}

#[test]
fn insert_same_key_twice_replaces_offset_and_keeps_count() {
    // 不变量：同一 key 插入两次时，offset 更新，record_count 仅增加 1
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let offset1 = engine.insert("test", b"duplicate", b"value1").unwrap();
    let count_after_first = engine.count("test").unwrap();

    let offset2 = engine.insert("test", b"duplicate", b"value2").unwrap();
    let count_after_second = engine.count("test").unwrap();

    assert_ne!(offset1, offset2, "同一 key 两次 insert 应返回不同 offset");
    assert_eq!(
        count_after_second, count_after_first,
        "重复 key 不应增加 record_count"
    );

    // 验证 get() 返回最新值
    let latest = engine.get("test", b"duplicate").unwrap();
    assert_eq!(latest, Some(b"value2".to_vec()), "get() 应返回最新值");
}

#[test]
fn insert_large_value_uses_vlog() {
    // 不变量：超大 value 应走 VLog 分离存储路径（而非行内）
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    // 创建超过阈值的超大 value（should_separate 阈值通常是 4KB）
    let large_value = vec![b'X'; 10_000];

    let _offset = engine.insert("test", b"large_key", &large_value).unwrap();

    // 不变量：即使走 VLog，get() 也应正确返回
    let read_back = engine.get("test", b"large_key").unwrap();
    assert_eq!(read_back, Some(large_value), "VLog 存储的值应能正确读取");
}

#[test]
fn insert_empty_value_is_handled() {
    // 不变量：空 value 应正常处理（既不 panic 也应能读回）
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let empty_value = b"";
    let offset = engine.insert("test", b"empty_key", empty_value).unwrap();

    let read_back = engine.get("test", b"empty_key").unwrap();
    assert_eq!(
        read_back,
        Some(empty_value.to_vec()),
        "空 value 应能正确读回"
    );
    assert!(offset > 0, "空 value 的 offset 仍应为正数");
}

#[test]
fn insert_into_nonexistent_namespace_returns_error() {
    // 不变量：向不存在的 namespace insert 应返回错误（不 panic）
    let engine = setup_test_engine();
    // 故意不创建 namespace

    let result = engine.insert("nonexistent", b"key", b"value");
    assert!(result.is_err(), "不存在的 namespace 应返回错误");
}

#[test]
fn insert_many_empty_pairs_returns_empty_offsets() {
    // 不变量：insert_many 空输入应返回空 Vec（不 panic）
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let offsets = engine.insert_many("test", &[]).unwrap();
    assert_eq!(offsets.len(), 0, "空 pairs 应返回空 offsets");
}

#[test]
fn insert_many_maintains_consistency() {
    // 不变量：insert_many 后所有 offset 可读，record_count 正确
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let initial_count = engine.count("test").unwrap();

    let pairs = vec![
        (b"k1".to_vec(), b"v1".to_vec()),
        (b"k2".to_vec(), b"v2".to_vec()),
        (b"k3".to_vec(), b"v3".to_vec()),
    ];

    let offsets = engine.insert_many("test", &pairs).unwrap();

    assert_eq!(offsets.len(), 3, "应返回 3 个 offset");

    // 验证所有 offset 可读
    for (i, (key, value)) in pairs.iter().enumerate() {
        let read = engine.get("test", key).unwrap();
        assert_eq!(read, Some(value.clone()), "offset {} 应可读", i);
    }

    let new_count = engine.count("test").unwrap();
    assert_eq!(new_count, initial_count + 3, "record_count 应增加 3");
}

#[test]
fn insert_many_with_duplicate_keys_replaces_correctly() {
    // 不变量：insert_many 包含重复 key 时，后出现的覆盖先出现的
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let pairs = vec![
        (b"dup".to_vec(), b"first".to_vec()),
        (b"unique".to_vec(), b"value".to_vec()),
        (b"dup".to_vec(), b"second".to_vec()), // 重复 key
    ];

    let offsets = engine.insert_many("test", &pairs).unwrap();
    assert_eq!(offsets.len(), 3, "应返回 3 个 offset");

    // 不变量：重复 key 的最终值应为最后一次插入的值
    let final_value = engine.get("test", b"dup").unwrap();
    assert_eq!(
        final_value,
        Some(b"second".to_vec()),
        "重复 key 应保留最后插入的值"
    );

    // record_count 应为 2（unique + dup）
    let count = engine.count("test").unwrap();
    assert_eq!(count, 2, "重复 key 不应重复计数");
}

#[test]
fn insert_many_raw_empty_pairs_returns_zero() {
    // 不变量：insert_many_raw 空输入应返回 0（新增计数）
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let count = engine.insert_many_raw("test", &[]).unwrap();
    assert_eq!(count, 0, "空 pairs 应返回 0");
}

#[test]
fn insert_many_raw_increments_count() {
    // 不变量：insert_many_raw 应返回新增记录数
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    let initial_count = engine.count("test").unwrap();

    let pairs = vec![
        (b"raw1".to_vec(), b"val1".to_vec()),
        (b"raw2".to_vec(), b"val2".to_vec()),
    ];

    let added = engine.insert_many_raw("test", &pairs).unwrap();
    assert_eq!(added, 2, "应返回新增记录数 2");

    // 验证数据可读（insert_many_raw 虽不维护二级索引，但主键索引应工作）
    for (key, expected_value) in &pairs {
        let read = engine.get("test", key).unwrap();
        assert_eq!(read, Some(expected_value.clone()), "raw 插入的数据应可读");
    }

    let new_count = engine.count("test").unwrap();
    assert_eq!(new_count, initial_count + 2, "count 应增加 2");
}

#[test]
fn insert_many_raw_with_duplicate_keys() {
    // 不变量：insert_many_raw 包含重复 key 时，仅计算新增数量
    let engine = setup_test_engine();
    engine.create_namespace("test").unwrap();

    // 先插入一条
    engine.insert("test", b"dup", b"first").unwrap();

    let pairs = vec![
        (b"new1".to_vec(), b"val1".to_vec()),
        (b"dup".to_vec(), b"second".to_vec()), // 重复，不算新增
    ];

    let added = engine.insert_many_raw("test", &pairs).unwrap();
    assert_eq!(added, 1, "仅 new1 是新增，dup 是覆盖");

    // 验证最终值
    let dup_value = engine.get("test", b"dup").unwrap();
    assert_eq!(dup_value, Some(b"second".to_vec()), "dup 应被覆盖");
}
