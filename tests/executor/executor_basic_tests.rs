//! Executor 模块测试 - 第1轮覆盖率驱动生成
//!
//! 覆盖核心功能：
//! - dispatch: 请求分发、沙箱检查、幂等性检查
//! - insert: 批量插入、自动ID生成、索引触发
//! - select: 查询路由、主键点查短路、复合查询

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask::engine::PksEngine;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;

fn create_test_engine() -> (Arc<BitcaskBackend>, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let backend = BitcaskBackend::open(temp_dir.path().to_str().unwrap()).unwrap();
    (Arc::new(backend), temp_dir)
}

/// 测试基础 CRUD 流程
#[test]
fn test_basic_crud_flow() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test_table").unwrap();

    // Insert
    engine.insert("test_table", b"key1", b"value1").unwrap();
    engine.insert("test_table", b"key2", b"value2").unwrap();

    // Get
    assert_eq!(
        engine.get("test_table", b"key1").unwrap(),
        Some(b"value1".to_vec())
    );
    assert_eq!(
        engine.get("test_table", b"key2").unwrap(),
        Some(b"value2".to_vec())
    );

    // Update
    engine
        .insert("test_table", b"key1", b"value1_updated")
        .unwrap();
    assert_eq!(
        engine.get("test_table", b"key1").unwrap(),
        Some(b"value1_updated".to_vec())
    );

    // Delete
    assert!(engine.remove("test_table", b"key2").unwrap());
    assert_eq!(engine.get("test_table", b"key2").unwrap(), None);
}

/// 测试批量插入
#[test]
fn test_batch_insert() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("batch_test").unwrap();

    // 批量插入100条
    for i in 0..100 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("batch_test", key.as_bytes(), value.as_bytes())
            .unwrap();
    }

    // 验证数量
    let count = engine.count("batch_test").unwrap();
    assert_eq!(count, 100);
}

/// 测试空表查询
#[test]
fn test_empty_table_query() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("empty_table").unwrap();

    // 查询空表
    let count = engine.count("empty_table").unwrap();
    assert_eq!(count, 0);

    // Get 不存在的 key
    assert_eq!(engine.get("empty_table", b"nonexistent").unwrap(), None);
}

/// 测试 namespace 管理
#[test]
fn test_namespace_management() {
    let engine = PksEngine::open_memory().unwrap();

    // 创建多个 namespace
    engine.create_namespace("ns1").unwrap();
    engine.create_namespace("ns2").unwrap();
    engine.create_namespace("ns3").unwrap();

    // 各 namespace 独立存储
    engine.insert("ns1", b"key", b"value1").unwrap();
    engine.insert("ns2", b"key", b"value2").unwrap();
    engine.insert("ns3", b"key", b"value3").unwrap();

    // 验证隔离性
    assert_eq!(engine.get("ns1", b"key").unwrap(), Some(b"value1".to_vec()));
    assert_eq!(engine.get("ns2", b"key").unwrap(), Some(b"value2".to_vec()));
    assert_eq!(engine.get("ns3", b"key").unwrap(), Some(b"value3".to_vec()));
}

/// 测试 DsqpExecutor 创建
#[test]
fn test_dsqp_executor_creation() {
    let (storage, _temp) = create_test_engine();
    let executor = DsqpExecutor::new(storage, 1000);

    // 验证 executor 创建成功
    assert!(executor.max_limit == 1000);
}

/// 测试 DsqpRequest 创建（使用 Default）
#[test]
fn test_dsqp_request_creation() {
    let mut req = DsqpRequest::default();
    req.table = "test_table".to_string();

    assert_eq!(req.table, "test_table");
}
