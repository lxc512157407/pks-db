//! Executor 模块并发安全测试 - 第4轮覆盖率驱动生成
//!
//! 覆盖并发场景：
//! - 多线程同时插入
//! - 多线程同时查询

use crate::storage::bitcask::engine::PksEngine;
use std::sync::Arc;
use std::thread;

/// 测试多线程同时插入
#[test]
fn test_concurrent_insert() {
    let engine = Arc::new(PksEngine::open_memory().unwrap());
    engine.create_namespace("concurrent_insert").unwrap();

    let mut handles = vec![];

    for i in 0..10 {
        let eng = Arc::clone(&engine);
        let handle = thread::spawn(move || {
            for j in 0..10 {
                let key = format!("thread_{}_key_{}", i, j);
                eng.insert("concurrent_insert", key.as_bytes(), b"value")
                    .unwrap();
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证总数：10线程 × 10条 = 100条
    let count = engine.count("concurrent_insert").unwrap();
    assert_eq!(count, 100);
}

/// 测试多线程同时查询
#[test]
fn test_concurrent_query() {
    let engine = Arc::new(PksEngine::open_memory().unwrap());
    engine.create_namespace("concurrent_query").unwrap();

    // 先插入数据
    for i in 0..100 {
        let key = format!("key_{}", i);
        engine
            .insert("concurrent_query", key.as_bytes(), b"value")
            .unwrap();
    }

    let mut handles = vec![];

    for i in 0..10 {
        let eng = Arc::clone(&engine);
        let handle = thread::spawn(move || {
            for j in 0..10 {
                let key = format!("key_{}", i * 10 + j);
                let result = eng.get("concurrent_query", key.as_bytes()).unwrap();
                assert!(result.is_some());
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }
}

/// 测试多线程读写混合
#[test]
fn test_concurrent_read_write() {
    let engine = Arc::new(PksEngine::open_memory().unwrap());
    engine.create_namespace("mixed_test").unwrap();

    // 先插入一些数据
    for i in 0..50 {
        let key = format!("initial_{}", i);
        engine
            .insert("mixed_test", key.as_bytes(), b"initial")
            .unwrap();
    }

    let mut handles = vec![];

    // 5个线程写入
    for i in 0..5 {
        let eng = Arc::clone(&engine);
        let handle = thread::spawn(move || {
            for j in 0..10 {
                let key = format!("write_{}_{}", i, j);
                eng.insert("mixed_test", key.as_bytes(), b"write").unwrap();
            }
        });
        handles.push(handle);
    }

    // 5个线程读取
    for i in 0..5 {
        let eng = Arc::clone(&engine);
        let handle = thread::spawn(move || {
            for j in 0..10 {
                let key = format!("initial_{}", i * 10 + j);
                eng.get("mixed_test", key.as_bytes()).unwrap();
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证总数：50初始 + 50写入 = 100
    let count = engine.count("mixed_test").unwrap();
    assert_eq!(count, 100);
}
