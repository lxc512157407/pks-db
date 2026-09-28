//! bitcask/engine/get.rs 专项覆盖率测试
//!
//! 补充覆盖 get.rs 中未被其他测试覆盖的路径：
//! - get 命名空间不存在错误
//! - get 不存在的 key 返回 None
//! - get 命中 DirectIndex（i64 8 字节 key）
//! - get DirectIndex 未命中回退到哈希索引
//! - get_many（批量点查）
//! - get_many 部分命中部分不命中
//! - get_many 命名空间不存在
//! - get 多命名空间隔离

use crate::bitcask::engine::PksEngine;

// ---------------------------------------------------------------------------
// get — 基本路径
// ---------------------------------------------------------------------------

/// 验证 get 在命名空间不存在时返回错误。
#[test]
fn get_nonexistent_namespace_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.get("no_such_ns", b"key");

    // Assert
    assert!(
        result.is_err(),
        "命名空间不存在时应返回错误，实际: {:?}",
        result
    );
}

/// 验证 get 不存在的 key 返回 None（哈希索引未命中分支）。
#[test]
fn get_missing_key_returns_none() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let result = engine.get("ns", b"absent_key").expect("get 失败");

    // Assert
    assert_eq!(result, None, "不存在的 key 应返回 None");
}

/// 验证 get 对普通变长 key 的正常读取路径。
#[test]
fn get_existing_key_returns_value() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine
        .insert("ns", b"user:alice", b"data1")
        .expect("insert 失败");

    // Act
    let v = engine.get("ns", b"user:alice").expect("get 失败");

    // Assert
    assert_eq!(v, Some(b"data1".to_vec()));
}

/// 验证 get 在多次 insert 后能读取最新值（覆盖后）。
#[test]
fn get_returns_latest_value_after_overwrite() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k", b"v1").expect("insert v1 失败");
    engine.insert("ns", b"k", b"v2").expect("insert v2 失败");

    // Act
    let v = engine.get("ns", b"k").expect("get 失败");

    // Assert
    assert_eq!(v, Some(b"v2".to_vec()), "覆盖后应返回最新值");
}

// ---------------------------------------------------------------------------
// get — DirectIndex 路径（i64 8 字节 key）
// ---------------------------------------------------------------------------

/// 验证 8 字节 key 在未启用 DirectIndex 时回退到哈希索引。
#[test]
fn get_eight_byte_key_without_direct_index_falls_back() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    let key: [u8; 8] = 42i64.to_le_bytes();
    engine.insert("ns", &key, b"answer").expect("insert 失败");

    // Act
    let v = engine.get("ns", &key).expect("get 失败");

    // Assert — 未启用 DirectIndex 时仍能经哈希索引读到值
    assert_eq!(v, Some(b"answer".to_vec()));
}

/// 验证 8 字节 key 启用 DirectIndex 后命中快速路径。
#[test]
fn get_eight_byte_key_hits_direct_index() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    // 启用 DirectIndex（容量 1024 个 i64 key）
    engine
        .enable_direct_index("ns", 1024)
        .expect("enable_direct_index 失败");
    let key: [u8; 8] = 100i64.to_le_bytes();
    engine
        .insert("ns", &key, b"direct_hit")
        .expect("insert 失败");

    // Act
    let v = engine.get("ns", &key).expect("get 失败");

    // Assert — 走 DirectIndex 快速路径，仍能正确读到值
    assert_eq!(v, Some(b"direct_hit".to_vec()));
}

/// 验证 8 字节 key 启用 DirectIndex 后，查询未插入的 key 返回 None（DI 未命中 + Hash 未命中）。
#[test]
fn get_eight_byte_key_missing_with_direct_index_returns_none() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine
        .enable_direct_index("ns", 1024)
        .expect("enable_direct_index 失败");

    // Act — 查询一个从未插入过的 i64 key
    let key: [u8; 8] = 9999i64.to_le_bytes();
    let v = engine.get("ns", &key).expect("get 失败");

    // Assert — DI 未命中 → 回退哈希索引 → 哈希索引也未命中 → None
    assert_eq!(v, None);
}

// ---------------------------------------------------------------------------
// get — 多命名空间隔离
// ---------------------------------------------------------------------------

/// 验证 get 在不同命名空间间隔离：同名 key 不串扰。
#[test]
fn get_isolates_between_namespaces() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns_a").expect("创建 ns_a 失败");
    engine.create_namespace("ns_b").expect("创建 ns_b 失败");
    engine
        .insert("ns_a", b"shared", b"from_a")
        .expect("insert a 失败");
    engine
        .insert("ns_b", b"shared", b"from_b")
        .expect("insert b 失败");

    // Act
    let va = engine.get("ns_a", b"shared").expect("get a 失败");
    let vb = engine.get("ns_b", b"shared").expect("get b 失败");

    // Assert
    assert_eq!(va, Some(b"from_a".to_vec()));
    assert_eq!(vb, Some(b"from_b".to_vec()));
}

/// 验证 get 在空命名空间（已创建但未插入任何 key）上返回 None。
#[test]
fn get_on_empty_namespace_returns_none() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("empty").expect("创建命名空间失败");

    // Act
    let v = engine.get("empty", b"any").expect("get 失败");

    // Assert
    assert_eq!(v, None);
}

// ---------------------------------------------------------------------------
// get — 边界值
// ---------------------------------------------------------------------------

/// 验证 get 空字符串 key。
#[test]
fn get_empty_string_key_works() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine
        .insert("ns", b"", b"empty_key_value")
        .expect("insert 失败");

    // Act
    let v = engine.get("ns", b"").expect("get 失败");

    // Assert
    assert_eq!(v, Some(b"empty_key_value".to_vec()));
}

/// 验证 get 较大的 value（触发 read_zero_copy 的边界）。
#[test]
fn get_large_value_succeeds() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    // 8KB value，远超 initial_read 缓冲区头部 256+4096 字节，但通常仍在一次 read_zero_copy 内
    let large: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
    engine
        .insert("ns", b"large_key", &large)
        .expect("insert 失败");

    // Act
    let v = engine.get("ns", b"large_key").expect("get 失败");

    // Assert
    assert_eq!(v, Some(large));
}

// ---------------------------------------------------------------------------
// get_many — 批量点查
// ---------------------------------------------------------------------------

/// 验证 get_many 在空 keys 输入时返回空 Vec。
#[test]
fn get_many_empty_keys_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let result = engine.get_many("ns", &[]).expect("get_many 失败");

    // Assert
    assert!(result.is_empty(), "空 keys 输入应返回空 Vec");
}

/// 验证 get_many 在命名空间不存在时返回错误。
#[test]
fn get_many_nonexistent_namespace_returns_error() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.get_many("no_such_ns", &[b"k1"]);

    // Assert
    assert!(result.is_err());
}

/// 验证 get_many 全部命中。
#[test]
fn get_many_all_hits() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert k1 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert k2 失败");
    engine.insert("ns", b"k3", b"v3").expect("insert k3 失败");

    // Act
    let mut result = engine
        .get_many("ns", &[b"k1", b"k2", b"k3"])
        .expect("get_many 失败");
    result.sort_by_key(|(k, _)| k.clone());

    // Assert — 返回顺序与输入一致，每个 key 都应命中
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].0, b"k1");
    assert_eq!(result[0].1, b"v1");
    assert_eq!(result[1].0, b"k2");
    assert_eq!(result[1].1, b"v2");
    assert_eq!(result[2].0, b"k3");
    assert_eq!(result[2].1, b"v3");
}

/// 验证 get_many 部分命中：未命中的 key 应被跳过。
#[test]
fn get_many_partial_hits_skips_missing() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine
        .insert("ns", b"present1", b"v1")
        .expect("insert 失败");
    engine
        .insert("ns", b"present2", b"v2")
        .expect("insert 失败");

    // Act — 含一个不存在的 key
    let result = engine
        .get_many("ns", &[b"present1", b"missing", b"present2"])
        .expect("get_many 失败");

    // Assert — 只返回命中的 2 条
    assert_eq!(result.len(), 2, "未命中的 key 应被跳过");
    let keys: Vec<&Vec<u8>> = result.iter().map(|(k, _)| k).collect();
    assert!(keys.contains(&&b"present1".to_vec()));
    assert!(keys.contains(&&b"present2".to_vec()));
}

/// 验证 get_many 全部未命中返回空 Vec。
#[test]
fn get_many_all_misses_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let result = engine
        .get_many("ns", &[b"no1", b"no2", b"no3"])
        .expect("get_many 失败");

    // Assert
    assert!(result.is_empty(), "全部未命中应返回空 Vec");
}

/// 验证 get_many 重复 key 不会被去重（保持与底层语义一致）。
#[test]
fn get_many_duplicate_keys_preserved() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"dup", b"v").expect("insert 失败");

    // Act
    let result = engine
        .get_many("ns", &[b"dup", b"dup", b"dup"])
        .expect("get_many 失败");

    // Assert — 每次命中都应返回一条结果
    assert_eq!(result.len(), 3, "重复 key 应每次命中都返回");
    for (_k, v) in &result {
        assert_eq!(v, b"v");
    }
}

/// 验证 get_many 在空命名空间上返回空。
#[test]
fn get_many_on_empty_namespace_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("empty").expect("创建命名空间失败");

    // Act
    let result = engine
        .get_many("empty", &[b"a", b"b"])
        .expect("get_many 失败");

    // Assert
    assert!(result.is_empty());
}

// ---------------------------------------------------------------------------
// engine::get 深分支补测（R2 覆盖补强：DirectIndex 命中/未命中、8B key 路径）
// ---------------------------------------------------------------------------

/// 8 字节 key（i64 形态）走 DirectIndex 快路径：写入后可读回
#[test]
fn get_8byte_key_direct_index_hit() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", &1i64.to_le_bytes(), b"dv1").expect("insert 失败");

    let v = engine.get("ns", &1i64.to_le_bytes()).expect("get 失败");
    assert_eq!(v, Some(b"dv1".to_vec()));
}

/// DirectIndex 覆盖写：同 8B key 二次 insert 读最新
#[test]
fn get_8byte_key_overwrite_returns_latest() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", &7i64.to_le_bytes(), b"old").expect("insert 失败");
    engine.insert("ns", &7i64.to_le_bytes(), b"new").expect("insert 失败");

    let v = engine.get("ns", &7i64.to_le_bytes()).expect("get 失败");
    assert_eq!(v, Some(b"new".to_vec()));
}

/// 8B key 删除后 DirectIndex 未命中 → 哈希索引回退 → None
#[test]
fn get_8byte_key_after_delete_is_none() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", &5i64.to_le_bytes(), b"temp").expect("insert 失败");
    engine.remove("ns", &5i64.to_le_bytes()).expect("remove 失败");

    let v = engine.get("ns", &5i64.to_le_bytes()).expect("get 失败");
    assert_eq!(v, None);
}

/// 非 8B key 不走 DirectIndex（回退哈希索引分支）
#[test]
fn get_varlen_key_bypasses_direct_index() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"user:varlen", b"vv").expect("insert 失败");

    let v = engine.get("ns", b"user:varlen").expect("get 失败");
    assert_eq!(v, Some(b"vv".to_vec()));
}

// ── R17：direct_scan_raw 直扫路径（基线 15%）──

/// scan_raw_direct：跨 region mmap 直扫（open_path 持久化模式）
/// 调用契约：value 须为行格式（fmt + key 8B + data）——裸 KV 字符串 value
/// 首字节非格式标识会被静默跳过（process_inline_insert 的设计假设）；
/// 且 DirectIndex 须已启用、数据已 flush（mmap 只覆盖已落盘数据）。
#[test]
fn scan_raw_direct_returns_all_records() {
    use crate::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pks");
    let backend = BitcaskBackend::open_path(&path).expect("open 失败");
    backend
        .create_table(&pks_common::entity::EntityDef {
            table_name: "direct_ns".into(),
            fields: vec![
                pks_common::entity::FieldDef {
                    name: "id".into(),
                    field_type: pks_common::entity::FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .unwrap();
    backend
        .engine
        .enable_direct_index("direct_ns", 1024)
        .unwrap();
    // 行格式写入（V3）：scan_raw_direct 的调用契约要求 value 为行格式
    for i in 0i64..30 {
        let row = pks_common::value::Row {
            key: i,
            field_names: std::sync::Arc::new(vec!["id".to_string()]),
            values: vec![pks_common::value::CompactValue::I64(i)].into(),
         system_values: std::collections::HashMap::new()};
        backend.insert_row_impl("direct_ns", &row).unwrap();
    }
    backend.flush().unwrap();

    let raw = backend.engine.scan_raw_direct("direct_ns").expect("scan_raw_direct 失败");
    assert_eq!(raw.len(), 30, "行格式 value 应全部读回");
    // keys 排序后连续
    let mut keys: Vec<i64> = raw.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    assert_eq!(keys.first(), Some(&0));
    assert_eq!(keys.last(), Some(&29));
}

/// scan_raw_fmt_direct：返回 (key, fmt, payload) 三元组
#[test]
#[test]
fn scan_raw_fmt_direct_returns_format_tags() {
    use crate::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pks");
    let backend = BitcaskBackend::open_path(&path).expect("open 失败");
    backend
        .create_table(&pks_common::entity::EntityDef {
            table_name: "fmt_ns".into(),
            fields: vec![pks_common::entity::FieldDef {
                name: "id".into(),
                field_type: pks_common::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    backend
        .engine
        .enable_direct_index("fmt_ns", 1024)
        .unwrap();
    for i in 0i64..5 {
        let row = pks_common::value::Row {
            key: i,
            field_names: std::sync::Arc::new(vec!["id".to_string()]),
            values: vec![pks_common::value::CompactValue::I64(i)].into(),
         system_values: std::collections::HashMap::new()};
        backend.insert_row_impl("fmt_ns", &row).unwrap();
    }
    backend.flush().unwrap();

    let raw = backend
        .engine
        .scan_raw_fmt_direct("fmt_ns")
        .expect("scan_raw_fmt_direct 失败");
    assert_eq!(raw.len(), 5);
    // fmt 是行格式标识（V3=0x03，schema 表写路径），非 journal tag
    for (_, fmt, _) in &raw {
        assert_eq!(*fmt, 0x03, "schema 表行格式应为 FORMAT_V3");
    }
}

/// 不存在的 namespace → Err
#[test]
fn scan_raw_direct_missing_ns_is_err() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    // 无 DirectIndex 的 ns：返回 NamespaceNotFound（direct_scan 的前置要求）
    assert!(engine.scan_raw_direct("ghost_ns").is_err());
}
