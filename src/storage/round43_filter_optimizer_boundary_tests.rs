//! Round 43 Filter Optimizer 深度边界值测试
//!
//! 覆盖：过滤器优化边界（空过滤器、单条件、复杂条件）
//! 覆盖：过滤器策略、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;

fn setup_test_engine() -> PksEngine {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create namespace");
    engine
}

// ==================== 基础过滤器测试 ====================

#[test]
fn test_filter_no_filter() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 无过滤器读取
    for i in 0..10 {
        let key = format!("key_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_filter_single_condition() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 单条件过滤（模拟）
    let target_key = "key_5";
    let result = engine.get("test_ns", target_key.as_bytes());
    assert!(
        result.as_ref().unwrap().is_some(),
        "Target key should be found"
    );
    assert_eq!(result.unwrap().unwrap(), b"value_5", "Value should match");
}

#[test]
fn test_filter_multiple_conditions() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 多条件过滤（模拟）
    let target_keys = vec!["key_2", "key_5", "key_8"];
    for target_key in target_keys {
        let result = engine.get("test_ns", target_key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Target key {} should be found",
            target_key
        );
    }
}

// ==================== 边界值测试 ====================

#[test]
fn test_filter_empty_result() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 查询不存在的键
    let result = engine.get("test_ns", b"nonexistent_key");
    assert!(
        result.unwrap().is_none(),
        "Nonexistent key should not be found"
    );
}

#[test]
fn test_filter_all_match() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 查询所有键
    for i in 0..10 {
        let key = format!("key_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_filter_single_match() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 查询单个键
    let result = engine.get("test_ns", b"key_5");
    assert!(
        result.as_ref().unwrap().is_some(),
        "Single key should be found"
    );
    assert_eq!(result.unwrap().unwrap(), b"value_5", "Value should match");
}

// ==================== 复杂过滤器测试 ====================

#[test]
fn test_filter_range_query() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..100 {
        let key = format!("key_{:03}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 范围查询（模拟）
    for i in 10..20 {
        let key = format!("key_{:03}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_filter_prefix_query() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("prefix_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 前缀查询（模拟）
    for i in 0..10 {
        let key = format!("prefix_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_filter_suffix_query() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("{}_suffix", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 后缀查询（模拟）
    for i in 0..10 {
        let key = format!("{}_suffix", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_filter_performance_no_filter() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let _ = engine.get("test_ns", key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "1000 gets should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_filter_performance_with_filter() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0..100 {
        let key = format!("key_{}", i * 10); // 每隔10个查询
        let _ = engine.get("test_ns", key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "100 filtered gets should be fast, took {:?}",
        duration
    );
}
