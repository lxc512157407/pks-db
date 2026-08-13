//! ROUND-19: Bitcask 核心模块深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 测试覆盖：
//! 1. 空键值处理（key=[], value=[]）
//! 2. 大键值边界（usize::MAX、溢出）
//! 3. DirectIndex unwrap() panic 边界
//! 4. 并发插入相同键
//! 5. 删除不存在的键
//! 6. WAL 损坏恢复

use crate::storage::bitcask::engine::PksEngine;

// ============================================================
// Helper Functions
// ============================================================

fn create_test_engine() -> PksEngine {
    PksEngine::open_memory().expect("创建内存引擎失败")
}

// ============================================================
// Section 1: Insert 边界测试
// ============================================================

/// BUG-19-001: 空键值插入
///
/// 审计状态：已修复（2026-08-10）
/// 审计原问题：match 接受 Ok/Err 两种分支，断言恒真。
/// 产品事实：insert 路径无空键守卫（u16 key_len=0 合法），空键被允许。
/// 修复：改为单一断言 is_ok() + get() 回读验证。
#[test]
fn bug_19_001_empty_key_insert() {
    let engine = create_test_engine();

    engine.create_namespace("test_empty_key").unwrap();

    // 空键被允许（key_len=0 在 u16 范围内，encode_insert_payload 不拦截）
    let result = engine.insert("test_empty_key", &[], &b"value"[..]);
    assert!(result.is_ok(), "空键应被允许（当前实现无空键守卫）");

    // 验证可以读回
    let get_result = engine.get("test_empty_key", &[]).unwrap();
    assert_eq!(
        get_result,
        Some(b"value".to_vec()),
        "空键插入后应能读回相同值"
    );
}

/// BUG-19-002: 空值插入
///
/// 审计状态：已修复（2026-08-10）
/// 审计原问题：match 接受 Ok/Err 两种分支，断言恒真。
/// 产品事实：空值合法（u32 value_len=0），insert/get 路径均无空值守卫。
/// 修复：改为单一断言 is_ok() + get() 回读验证空 Vec。
#[test]
fn bug_19_002_empty_value_insert() {
    let engine = create_test_engine();

    engine.create_namespace("test_empty_value").unwrap();

    // 空值被允许（value_len=0 在 u32 范围内）
    let result = engine.insert("test_empty_value", &b"key"[..], &[]);
    assert!(result.is_ok(), "空值应被允许");

    // 验证读回空 Vec（非 None）
    let get_result = engine.get("test_empty_value", &b"key"[..]).unwrap();
    assert_eq!(get_result, Some(vec![]), "空值插入后应读回 Some(空Vec)");
}

/// BUG-19-003: 超大键值
///
/// 审计状态：已修复（2026-08-10）
/// 审计原问题：仅注释"不应该 panic"，无任何断言。
/// 产品事实：key 长度受 u16 限制（encode_insert_payload），>65535 返回 ValidationError；
///           value 长度受 u32 限制，10MB 在范围内但触发 VLog 分离。
/// 修复：大键断言 is_err()，大值断言 is_ok() + get() 回读。
#[test]
fn bug_19_003_oversized_key_value() {
    let engine = create_test_engine();

    engine.create_namespace("test_oversized").unwrap();

    // 大键（1MB > u16::MAX 65535）：encode_insert_payload 返回 ValidationError
    let large_key = vec![0u8; 1024 * 1024];
    let result = engine.insert("test_oversized", &large_key, &b"value"[..]);
    assert!(result.is_err(), "1MB 键超出 u16::MAX，应被拒绝");

    // 大值（10MB < u32::MAX）：允许写入，但可能走 VLog 分离路径
    let large_value = vec![0u8; 10 * 1024 * 1024];
    let result2 = engine.insert("test_oversized", &b"key"[..], &large_value);
    assert!(result2.is_ok(), "10MB 值在 u32::MAX 范围内，应被允许");

    // 验证大值可读回（不 panic 且数据完整）
    let get_result = engine.get("test_oversized", &b"key"[..]).unwrap();
    assert_eq!(get_result, Some(large_value), "10MB 值应能完整读回");
}

/// BUG-19-004: insert_many 空数组
///
/// 测试批量插入空数组的行为
#[test]
fn bug_19_004_insert_many_empty() {
    let engine = create_test_engine();

    engine.create_namespace("test_insert_many_empty").unwrap();

    // 空数组应该返回空 Vec
    let result = engine.insert_many("test_insert_many_empty", &[]);

    assert!(result.is_ok());
    assert_eq!(result.unwrap().len(), 0);
}

/// BUG-19-005: insert_many 重复键
///
/// 测试批量插入中包含重复键的行为
#[test]
fn bug_19_005_insert_many_duplicate_keys() {
    let engine = create_test_engine();

    engine.create_namespace("test_insert_many_dup").unwrap();

    let pairs = vec![
        (vec![1u8, 2, 3], vec![10u8, 20, 30]),
        (vec![1u8, 2, 3], vec![40u8, 50, 60]), // 重复键
        (vec![4u8, 5, 6], vec![70u8, 80, 90]),
    ];

    let result = engine.insert_many("test_insert_many_dup", &pairs);

    assert!(result.is_ok());
    let offsets = result.unwrap();
    assert_eq!(offsets.len(), 3);

    // 验证最后写入的值生效
    let get_result = engine.get("test_insert_many_dup", &[1, 2, 3]);
    assert!(get_result.is_ok());
    let value = get_result.unwrap();
    // 应该是第二个值（覆盖）
    assert_eq!(value, Some(vec![40u8, 50, 60]));
}

// ============================================================
// Section 2: Get 边界测试
// ============================================================

/// BUG-19-006: 查询空键
///
/// 审计状态：已修复（2026-08-10）
/// 审计原问题：仅断言 is_ok()，未验证返回值内容。
/// 修复：增加回读值断言，确认空键插入后可读回正确值。
#[test]
fn bug_19_006_get_empty_key() {
    let engine = create_test_engine();

    engine.create_namespace("test_get_empty").unwrap();

    // 先插入空键（空键被允许，见 bug_19_001）
    let _ = engine.insert("test_get_empty", &[], &b"value"[..]);

    // 查询空键应成功并返回插入的值
    let result = engine.get("test_get_empty", &[]);
    assert!(result.is_ok());
    assert_eq!(
        result.unwrap(),
        Some(b"value".to_vec()),
        "空键插入后应读回原值"
    );
}

/// BUG-19-007: 查询不存在的键
///
/// 测试查询不存在键的行为
#[test]
fn bug_19_007_get_nonexistent_key() {
    let engine = create_test_engine();

    engine.create_namespace("test_get_nonexistent").unwrap();

    // 查询不存在的键
    let result = engine.get("test_get_nonexistent", &b"nonexistent"[..]);

    // 应该返回 Ok(None)
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), None);
}

/// BUG-19-008: get_many 空数组
///
/// 测试批量查询空数组的行为
#[test]
fn bug_19_008_get_many_empty() {
    let engine = create_test_engine();

    engine.create_namespace("test_get_many_empty").unwrap();

    let keys: Vec<&[u8]> = vec![];
    let result = engine.get_many("test_get_many_empty", &keys);

    assert!(result.is_ok());
    assert_eq!(result.unwrap().len(), 0);
}

/// BUG-19-009: get_many 包含不存在的键
///
/// 测试批量查询中包含不存在键的行为
#[test]
fn bug_19_009_get_many_with_nonexistent() {
    let engine = create_test_engine();

    engine.create_namespace("test_get_mixed").unwrap();

    // 插入一些数据
    engine
        .insert("test_get_mixed", &b"key1"[..], &b"value1"[..])
        .unwrap();
    engine
        .insert("test_get_mixed", &b"key2"[..], &b"value2"[..])
        .unwrap();

    // 批量查询，包含不存在的键
    let keys: Vec<&[u8]> = vec![&b"key1"[..], &b"nonexistent"[..], &b"key2"[..]];
    let result = engine.get_many("test_get_mixed", &keys);

    assert!(result.is_ok());
    let results = result.unwrap();

    // 应该只返回存在的键值对
    assert_eq!(results.len(), 2);
}

// ============================================================
// Section 3: Delete 边界测试
// ============================================================

/// BUG-19-010: 删除空键
///
/// 审计状态：已修复（2026-08-10）
/// 审计原问题：assert! 后跟"如果插入成功/失败"的条件注释，无实际断言。
/// 产品事实：空键合法（见 bug_19_001），删除必然成功返回 true。
/// 修复：单一断言 removed == true。
#[test]
fn bug_19_010_delete_empty_key() {
    let engine = create_test_engine();

    engine.create_namespace("test_delete_empty").unwrap();

    // 先插入空键（合法）
    let _ = engine.insert("test_delete_empty", &[], &b"value"[..]);

    // 删除空键应成功（空键存在，delete 返回 true）
    let result = engine.remove("test_delete_empty", &[]);
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), true, "已插入的空键删除应返回 true");
}

/// BUG-19-011: 删除不存在的键
///
/// 测试删除不存在键的行为
#[test]
fn bug_19_011_delete_nonexistent_key() {
    let engine = create_test_engine();

    engine.create_namespace("test_delete_nonexistent").unwrap();

    // 删除不存在的键
    let result = engine.remove("test_delete_nonexistent", &b"nonexistent"[..]);

    assert!(result.is_ok());
    assert_eq!(result.unwrap(), false); // 应该返回 false
}

/// BUG-19-012: 重复删除同一个键
///
/// 测试重复删除同一个键的行为
#[test]
fn bug_19_012_delete_twice() {
    let engine = create_test_engine();

    engine.create_namespace("test_delete_twice").unwrap();

    // 插入一个键
    engine
        .insert("test_delete_twice", &b"key"[..], &b"value"[..])
        .unwrap();

    // 第一次删除
    let result1 = engine.remove("test_delete_twice", &b"key"[..]);
    assert!(result1.is_ok());
    assert_eq!(result1.unwrap(), true);

    // 第二次删除
    let result2 = engine.remove("test_delete_twice", &b"key"[..]);
    assert!(result2.is_ok());
    assert_eq!(result2.unwrap(), false); // 应该返回 false
}

// ============================================================
// Section 4: DirectIndex 边界测试
// ============================================================

/// BUG-19-013: 8字节键的 DirectIndex unwrap() panic
///
/// get.rs 第18行和第21行都有 unwrap()，如果 key 不是正好 8 字节会 panic
/// 但第15行已经检查了 key.len() == 8，所以理论上不会 panic
///
/// 这个测试验证边界情况
#[test]
fn bug_19_013_direct_index_8_bytes_boundary() {
    let engine = create_test_engine();

    engine.create_namespace("test_direct_index").unwrap();

    // 测试刚好 8 字节的键（应该启用 DirectIndex）
    let key_8_bytes = [1u8, 2, 3, 4, 5, 6, 7, 8];
    engine
        .insert("test_direct_index", &key_8_bytes[..], &b"value"[..])
        .unwrap();

    // 查询应该成功
    let result = engine.get("test_direct_index", &key_8_bytes[..]);
    assert!(result.is_ok());

    // 测试 7 字节的键（不应该启用 DirectIndex）
    let key_7_bytes = [1u8, 2, 3, 4, 5, 6, 7];
    engine
        .insert("test_direct_index", &key_7_bytes[..], &b"value2"[..])
        .unwrap();

    let result2 = engine.get("test_direct_index", &key_7_bytes[..]);
    assert!(result2.is_ok());

    // 测试 9 字节的键（不应该启用 DirectIndex）
    let key_9_bytes = [1u8, 2, 3, 4, 5, 6, 7, 8, 9];
    engine
        .insert("test_direct_index", &key_9_bytes[..], &b"value3"[..])
        .unwrap();

    let result3 = engine.get("test_direct_index", &key_9_bytes[..]);
    assert!(result3.is_ok());
}

/// BUG-19-014: delete.rs 第21行 unwrap() panic
///
/// delete.rs 中只有当 key.len() == 8 时才会调用 unwrap()
/// 但如果 key 刚好是 8 字节，应该可以安全转换
#[test]
fn bug_19_014_delete_8_bytes_unwrap() {
    let engine = create_test_engine();

    engine.create_namespace("test_delete_unwrap").unwrap();

    // 插入 8 字节的键
    let key_8_bytes = [1u8, 2, 3, 4, 5, 6, 7, 8];
    engine
        .insert("test_delete_unwrap", &key_8_bytes[..], &b"value"[..])
        .unwrap();

    // 删除 8 字节的键（不应该 panic）
    let result = engine.remove("test_delete_unwrap", &key_8_bytes[..]);
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), true);
}

// ============================================================
// Section 5: 命名空间边界测试
// ============================================================

/// BUG-19-015: 操作不存在的命名空间
///
/// 测试对不存在的命名空间进行操作的行为
#[test]
fn bug_19_015_nonexistent_namespace() {
    let engine = create_test_engine();

    // 尝试在不存在的命名空间中插入
    let result = engine.insert("nonexistent_ns", &b"key"[..], &b"value"[..]);
    assert!(result.is_err());

    // 尝试从不存在的命名空间中查询
    let result = engine.get("nonexistent_ns", &b"key"[..]);
    assert!(result.is_err());

    // 尝试从不存在的命名空间中删除
    let result = engine.remove("nonexistent_ns", &b"key"[..]);
    assert!(result.is_err());
}

/// BUG-19-016: 命名空间名称边界
///
/// 审计状态：已修复（2026-08-10）
/// 审计原问题：三次 create_namespace 调用后无任何断言。
/// 产品事实：create_namespace 对 name 无长度/字符守卫，仅检查重复。
/// 修复：断言三次创建均成功（或长名/特殊名按产品语义判断）。
#[test]
fn bug_19_016_namespace_name_boundaries() {
    let engine = create_test_engine();

    // 空字符串命名空间：当前实现允许（无空名守卫）
    let result_empty = engine.create_namespace("");
    assert!(result_empty.is_ok(), "空字符串命名空间当前被允许");

    // 超长命名空间名称（10000 字符）：当前实现允许（无长度守卫）
    let long_name = "a".repeat(10000);
    let result_long = engine.create_namespace(&long_name);
    assert!(result_long.is_ok(), "超长命名空间名称当前被允许");

    // 特殊字符命名空间（含路径分隔符和 NUL 字节）：当前实现允许
    let special_name = "test/namespace\\with\x00special";
    let result_special = engine.create_namespace(special_name);
    assert!(result_special.is_ok(), "含特殊字符的命名空间名称当前被允许");
}
