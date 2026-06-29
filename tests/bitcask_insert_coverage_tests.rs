//! bitcask/engine/insert.rs 专项覆盖率测试
//!
//! 补充覆盖 insert.rs 中未被 batch_insert.rs 覆盖的路径：
//! - insert_many 空输入
//! - insert_many_raw（批量轻量导入，不维护字段索引）
//! - build_secondary_indexes（重建字段索引 + live_keys）
//! - insert/insert_many 错误路径（命名空间不存在）
//! - insert 覆盖（Replaced 分支）
//! - insert_many 混合新增/覆盖

use pks_db::storage::bitcask::engine::PksEngine;

// ---------------------------------------------------------------------------
// insert — 基本路径
// ---------------------------------------------------------------------------

/// 验证单条 insert 后 get 能正确读取
#[test]
fn insert_single_then_get_returns_value() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let offset = engine
        .insert("ns", b"key1", b"value1")
        .expect("insert 失败");

    // Assert
    assert!(offset > 0, "insert 返回的 offset 应为非零正值");
    assert_eq!(
        engine.get("ns", b"key1").expect("get 失败"),
        Some(b"value1".to_vec()),
        "insert 后应能读到值"
    );
}

/// 验证 insert 覆盖旧值（Replaced 分支）
#[test]
fn insert_overwrite_replaces_old_value() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    engine
        .insert("ns", b"k", b"old")
        .expect("第一次 insert 失败");
    engine.insert("ns", b"k", b"new").expect("覆盖 insert 失败");

    assert_eq!(
        engine.get("ns", b"k").expect("get 失败"),
        Some(b"new".to_vec()),
        "覆盖后应返回新值"
    );
    // count 不应增加（是覆盖不是新增）
    assert_eq!(
        engine.count("ns").expect("count 失败"),
        1,
        "覆盖不增加 count"
    );
}

/// 验证 insert 到不存在的命名空间返回错误
#[test]
fn insert_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    let result = engine.insert("no_such_ns", b"k", b"v");
    assert!(result.is_err(), "不存在的命名空间应返回错误");
}

/// 验证 insert 大 value（可能触发 VLog 分离路径）
#[test]
fn insert_large_value_succeeds() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // 构造大 value（>4KB 常见 VLog 分离阈值）
    let large_value = vec![0xABu8; 8192];

    engine
        .insert("ns", b"big_key", &large_value)
        .expect("大 value insert 失败");

    let got = engine.get("ns", b"big_key").expect("get 失败");
    assert_eq!(got, Some(large_value), "大 value 往返应一致");
}

// ---------------------------------------------------------------------------
// insert_many — 边界路径
// ---------------------------------------------------------------------------

/// 验证 insert_many 空输入返回空 Vec
#[test]
fn insert_many_empty_pairs_returns_empty_vec() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let result = engine.insert_many("ns", &[]).expect("空输入不应报错");

    assert!(result.is_empty(), "空输入应返回空 Vec");
}

/// 验证 insert_many 到不存在的命名空间返回错误
#[test]
fn insert_many_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    let pairs = vec![(b"k".to_vec(), b"v".to_vec())];
    let result = engine.insert_many("no_such_ns", &pairs);
    assert!(result.is_err(), "不存在的命名空间应返回错误");
}

/// 验证 insert_many 混合新增和覆盖
#[test]
fn insert_many_mixed_new_and_overwrite() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // 先插入 k1
    engine.insert("ns", b"k1", b"old1").expect("预插入失败");

    // 批量：k1 覆盖 + k2 新增
    let pairs = vec![
        (b"k1".to_vec(), b"new1".to_vec()),
        (b"k2".to_vec(), b"val2".to_vec()),
    ];
    let offsets = engine.insert_many("ns", &pairs).expect("insert_many 失败");

    assert_eq!(offsets.len(), 2, "应返回 2 个 offset");
    assert_eq!(engine.count("ns").expect("count 失败"), 2, "应有 2 条记录");
    assert_eq!(
        engine.get("ns", b"k1").expect("get 失败"),
        Some(b"new1".to_vec()),
        "k1 应被覆盖"
    );
    assert_eq!(
        engine.get("ns", b"k2").expect("get 失败"),
        Some(b"val2".to_vec()),
        "k2 应为新增"
    );
}

/// 验证 insert_many 多条全部新增后 count 正确
#[test]
fn insert_many_all_new_increments_count() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..10)
        .map(|i| {
            (
                format!("k{}", i).into_bytes(),
                format!("v{}", i).into_bytes(),
            )
        })
        .collect();

    let offsets = engine.insert_many("ns", &pairs).expect("insert_many 失败");

    assert_eq!(offsets.len(), 10, "应返回 10 个 offset");
    assert_eq!(engine.count("ns").expect("count 失败"), 10);
}

// ---------------------------------------------------------------------------
// insert_many_raw — 轻量批量导入
// ---------------------------------------------------------------------------

/// 验证 insert_many_raw 正常写入并返回新增计数
#[test]
fn insert_many_raw_basic_returns_new_count() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..5)
        .map(|i| {
            (
                format!("k{}", i).into_bytes(),
                format!("v{}", i).into_bytes(),
            )
        })
        .collect();

    let count = engine
        .insert_many_raw("ns", &pairs)
        .expect("insert_many_raw 失败");

    assert_eq!(count, 5, "应新增 5 条记录");
    assert_eq!(engine.record_count("ns").expect("record_count 失败"), 5);
}

/// 验证 insert_many_raw 空输入返回 0
#[test]
fn insert_many_raw_empty_returns_zero() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let count = engine.insert_many_raw("ns", &[]).expect("空输入不应报错");

    assert_eq!(count, 0, "空输入应返回 0");
}

/// 验证 insert_many_raw 到不存在的命名空间返回错误
#[test]
fn insert_many_raw_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    let pairs = vec![(b"k".to_vec(), b"v".to_vec())];
    let result = engine.insert_many_raw("no_such_ns", &pairs);
    assert!(result.is_err(), "不存在的命名空间应返回错误");
}

/// 验证 insert_many_raw 覆盖时不增加计数
#[test]
fn insert_many_raw_overwrite_does_not_increment_count() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // 先 raw 导入
    let pairs1 = vec![
        (b"k1".to_vec(), b"v1".to_vec()),
        (b"k2".to_vec(), b"v2".to_vec()),
    ];
    let count1 = engine
        .insert_many_raw("ns", &pairs1)
        .expect("第一次 raw 导入失败");
    assert_eq!(count1, 2, "第一次应新增 2 条");

    // 再次 raw 导入相同 key（覆盖）
    let pairs2 = vec![
        (b"k1".to_vec(), b"v1_new".to_vec()),
        (b"k2".to_vec(), b"v2_new".to_vec()),
    ];
    let count2 = engine
        .insert_many_raw("ns", &pairs2)
        .expect("第二次 raw 导入失败");
    assert_eq!(count2, 0, "覆盖不应增加 count");
}

/// 验证 insert_many_raw 大批量导入
#[test]
fn insert_many_raw_large_batch() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..500)
        .map(|i| (format!("raw-key-{:04}", i).into_bytes(), b"data".to_vec()))
        .collect();

    let count = engine
        .insert_many_raw("ns", &pairs)
        .expect("大批量 raw 导入失败");

    assert_eq!(count, 500, "应新增 500 条记录");
}

// ---------------------------------------------------------------------------
// build_secondary_indexes — 重建索引
// ---------------------------------------------------------------------------

/// 验证 build_secondary_indexes 在 raw 导入后重建索引
#[test]
fn build_secondary_indexes_after_raw_import() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // raw 导入（不维护 live_keys 和字段索引）
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..10)
        .map(|i| {
            (
                format!("k{}", i).into_bytes(),
                format!("v{}", i).into_bytes(),
            )
        })
        .collect();
    engine.insert_many_raw("ns", &pairs).expect("raw 导入失败");

    // 重建索引
    let rebuilt = engine.build_secondary_indexes("ns").expect("重建索引失败");

    assert_eq!(rebuilt, 10, "应重建 10 条记录的索引");
}

/// 验证 build_secondary_indexes 到不存在的命名空间返回错误
#[test]
fn build_secondary_indexes_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    let result = engine.build_secondary_indexes("no_such_ns");
    assert!(result.is_err(), "不存在的命名空间应返回错误");
}

/// 验证 build_secondary_indexes 空命名空间返回 0
#[test]
fn build_secondary_indexes_empty_namespace_returns_zero() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let count = engine
        .build_secondary_indexes("ns")
        .expect("空命名空间重建不应报错");

    assert_eq!(count, 0, "空命名空间应重建 0 条");
}

/// 验证 build_secondary_indexes 多次调用幂等
#[test]
fn build_secondary_indexes_idempotent() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // 正常 insert（已维护索引）
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert 失败");

    // 第一次重建
    let count1 = engine
        .build_secondary_indexes("ns")
        .expect("第一次重建失败");

    // 第二次重建
    let count2 = engine
        .build_secondary_indexes("ns")
        .expect("第二次重建失败");

    assert_eq!(count1, count2, "多次重建结果应一致");
    assert_eq!(count1, 2, "应重建 2 条记录");
}

/// 验证 build_secondary_indexes 在 raw 导入后 get 能正确读取
#[test]
fn build_secondary_indexes_restores_get_after_raw() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // raw 导入（不走字段索引）
    engine
        .insert_many_raw("ns", &[(b"k1".to_vec(), b"v1".to_vec())])
        .expect("raw 导入失败");

    // 重建索引
    engine.build_secondary_indexes("ns").expect("重建索引失败");

    // get 应能读到
    assert_eq!(
        engine.get("ns", b"k1").expect("get 失败"),
        Some(b"v1".to_vec()),
        "重建索引后 get 应返回正确值"
    );
}

// ---------------------------------------------------------------------------
// insert + i64 key — DirectIndex 路径
// ---------------------------------------------------------------------------

/// 验证 8 字节 i64 key 的 insert 操作正常工作
#[test]
fn insert_i64_key_eight_bytes_works() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // 8 字节 i64 key
    let key = 42i64.to_le_bytes();
    engine
        .insert("ns", &key, b"value42")
        .expect("i64 key insert 失败");

    assert_eq!(
        engine.get("ns", &key).expect("get 失败"),
        Some(b"value42".to_vec()),
        "8 字节 key 应能正确写入读取"
    );
}

/// 验证 insert_many 后 record_count 正确
#[test]
fn insert_many_updates_record_count() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..20)
        .map(|i| {
            (
                format!("k{}", i).into_bytes(),
                format!("v{}", i).into_bytes(),
            )
        })
        .collect();

    engine.insert_many("ns", &pairs).expect("insert_many 失败");

    assert_eq!(
        engine.record_count("ns").expect("record_count 失败"),
        20,
        "record_count 应为 20"
    );
}

/// 验证 insert 多个 key 后 count 正确递增
#[test]
fn insert_multiple_keys_increments_count() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    for i in 0..5 {
        let key = format!("k{}", i);
        let val = format!("v{}", i);
        engine
            .insert("ns", key.as_bytes(), val.as_bytes())
            .expect("insert 失败");
    }

    assert_eq!(engine.count("ns").expect("count 失败"), 5);
}

/// 验证多命名空间 insert 隔离
#[test]
fn insert_isolates_between_namespaces() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns1").expect("创建 ns1 失败");
    engine.create_namespace("ns2").expect("创建 ns2 失败");

    engine
        .insert("ns1", b"key", b"val_ns1")
        .expect("ns1 insert 失败");
    engine
        .insert("ns2", b"key", b"val_ns2")
        .expect("ns2 insert 失败");

    assert_eq!(
        engine.get("ns1", b"key").expect("get ns1 失败"),
        Some(b"val_ns1".to_vec()),
        "ns1 应有自己的值"
    );
    assert_eq!(
        engine.get("ns2", b"key").expect("get ns2 失败"),
        Some(b"val_ns2".to_vec()),
        "ns2 应有自己的值"
    );
}

/// 验证 insert 后 insert_many 覆盖
#[test]
fn insert_then_insert_many_overwrite() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    engine.insert("ns", b"k", b"original").expect("insert 失败");

    let pairs = vec![(b"k".to_vec(), b"batch_overwritten".to_vec())];
    engine.insert_many("ns", &pairs).expect("insert_many 失败");

    assert_eq!(
        engine.get("ns", b"k").expect("get 失败"),
        Some(b"batch_overwritten".to_vec()),
        "insert_many 应覆盖 insert 的值"
    );
}

/// 验证 insert_many_raw 后 insert 正常工作（混合路径）
#[test]
fn insert_after_insert_many_raw_works() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // raw 导入
    engine
        .insert_many_raw("ns", &[(b"raw_k".to_vec(), b"raw_v".to_vec())])
        .expect("raw 导入失败");

    // 正常 insert
    engine
        .insert("ns", b"normal_k", b"normal_v")
        .expect("正常 insert 失败");

    assert_eq!(
        engine.get("ns", b"raw_k").expect("get raw 失败"),
        Some(b"raw_v".to_vec()),
    );
    assert_eq!(
        engine.get("ns", b"normal_k").expect("get normal 失败"),
        Some(b"normal_v".to_vec()),
    );
}
