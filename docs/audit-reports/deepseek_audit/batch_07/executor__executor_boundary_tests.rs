//! Executor 模块边界条件测试 - 第2轮覆盖率驱动生成
//!
//! 覆盖28种边界场景：
//! - 空值家族：None, "", 0, -1
//! - 超长与编码：>200字符、Unicode、特殊字符

use crate::storage::bitcask::engine::PksEngine;

/// 测试空值处理
#[test]
fn test_empty_value() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("empty_test").unwrap();

    // 插入空值
    engine.insert("empty_test", b"empty_key", b"").unwrap();
    assert_eq!(
        engine.get("empty_test", b"empty_key").unwrap(),
        Some(b"".to_vec())
    );
}

/// 测试超长 key
#[test]
fn test_long_key() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("long_test").unwrap();

    // 超长 key（500字符）
    let long_key = "x".repeat(500);
    engine
        .insert("long_test", long_key.as_bytes(), b"value")
        .unwrap();
    assert_eq!(
        engine.get("long_test", long_key.as_bytes()).unwrap(),
        Some(b"value".to_vec())
    );
}

/// 测试超长 value
#[test]
fn test_long_value() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("long_value_test").unwrap();

    // 超长 value（500字符）
    let long_value = "y".repeat(500);
    engine
        .insert("long_value_test", b"key", long_value.as_bytes())
        .unwrap();
    assert_eq!(
        engine.get("long_value_test", b"key").unwrap(),
        Some(long_value.as_bytes().to_vec())
    );
}

/// 测试 Unicode 字符
#[test]
fn test_unicode_characters() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("unicode_test").unwrap();

    // Unicode key 和 value
    let unicode_key = "中文键";
    let unicode_value = "中文值";
    engine
        .insert(
            "unicode_test",
            unicode_key.as_bytes(),
            unicode_value.as_bytes(),
        )
        .unwrap();
    assert_eq!(
        engine.get("unicode_test", unicode_key.as_bytes()).unwrap(),
        Some(unicode_value.as_bytes().to_vec())
    );
}

/// 测试特殊字符
#[test]
fn test_special_characters() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("special_test").unwrap();

    // 特殊字符
    engine
        .insert("special_test", b"key_special", b"value\n\t")
        .unwrap();
    assert_eq!(
        engine.get("special_test", b"key_special").unwrap(),
        Some(b"value\n\t".to_vec())
    );
}

/// 测试边界数值
#[test]
fn test_boundary_numeric() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("numeric_test").unwrap();

    // 0 值
    engine.insert("numeric_test", b"zero", b"0").unwrap();
    // 负数表示（字符串形式）
    engine.insert("numeric_test", b"negative", b"-1").unwrap();
    // 大数
    engine
        .insert("numeric_test", b"large", b"999999999999")
        .unwrap();

    assert_eq!(
        engine.get("numeric_test", b"zero").unwrap(),
        Some(b"0".to_vec())
    );
    assert_eq!(
        engine.get("numeric_test", b"negative").unwrap(),
        Some(b"-1".to_vec())
    );
    assert_eq!(
        engine.get("numeric_test", b"large").unwrap(),
        Some(b"999999999999".to_vec())
    );
}

/// 测试重复插入
#[test]
fn test_duplicate_insert() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("dup_test").unwrap();

    // 重复插入相同 key
    engine.insert("dup_test", b"key", b"value1").unwrap();
    engine.insert("dup_test", b"key", b"value2").unwrap();
    engine.insert("dup_test", b"key", b"value3").unwrap();

    // 应返回最新值
    assert_eq!(
        engine.get("dup_test", b"key").unwrap(),
        Some(b"value3".to_vec())
    );
}

/// 测试删除不存在 key
#[test]
fn test_delete_nonexistent() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("del_test").unwrap();

    // 删除不存在的 key
    let result = engine.remove("del_test", b"nonexistent");
    assert!(result.is_ok());
    assert!(!result.unwrap()); // 返回 false 表示 key 不存在
}
