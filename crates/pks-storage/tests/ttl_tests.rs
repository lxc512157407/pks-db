//! ttl 模块测试
//!
//! 测试 TTL 自动过期清理功能：
//! - TTL 注册
//! - 过期检查
//! - 生命周期管理
//! - 清理操作

use pks_storage::ttl::*;
use std::thread;
use std::time::Duration;

#[test]
fn test_ttl_manager_default() {
    let manager = TtlManager::default();
    assert_eq!(manager.len(), 0);
}

#[test]
fn test_ttl_manager_new() {
    let manager = TtlManager::new();
    assert_eq!(manager.len(), 0);
}

#[test]
fn test_ttl_register_basic() {
    let manager = TtlManager::new();

    manager.register("users", 1, 60);

    // 等待一小段时间确保注册完成
    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 1);
}

#[test]
fn test_ttl_register_zero_ttl() {
    let manager = TtlManager::new();

    manager.register("users", 1, 0);

    thread::sleep(Duration::from_millis(10));

    // TTL为0不应该注册
    assert_eq!(manager.len(), 0);
}

#[test]
fn test_ttl_is_alive_immediate() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);

    thread::sleep(Duration::from_millis(10));

    // 刚注册的条目应该是活着的
    assert!(manager.is_alive("sessions", 1));
}

#[test]
fn test_ttl_is_alive_expired() {
    let manager = TtlManager::new();

    // 注册1秒TTL
    manager.register("sessions", 1, 1);

    thread::sleep(Duration::from_millis(10));

    // 立即检查应该还是活着的
    assert!(manager.is_alive("sessions", 1));

    // 等待过期
    thread::sleep(Duration::from_secs(2));

    // 过期后应该不再活着
    assert!(!manager.is_alive("sessions", 1));
}

#[test]
fn test_ttl_is_alive_non_existent() {
    let manager = TtlManager::new();

    // 不存在的条目应该返回 false
    assert!(!manager.is_alive("nonexistent", 999));
}

#[test]
fn test_ttl_has_ttl() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);

    thread::sleep(Duration::from_millis(10));

    // 注册了的条目应该有 TTL
    assert!(manager.has_ttl("sessions", 1));

    // 不存在的条目不应该有 TTL
    assert!(!manager.has_ttl("sessions", 999));
}

#[test]
fn test_ttl_has_ttl_expired() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 1);

    thread::sleep(Duration::from_millis(10));

    // 即使过期了，也认为曾经有 TTL
    assert!(manager.has_ttl("sessions", 1));

    // 等待过期
    thread::sleep(Duration::from_secs(2));

    // 过期后仍然应该返回 true（曾经注册过）
    assert!(manager.has_ttl("sessions", 1));
}

#[test]
fn test_ttl_is_expired_immediate() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);

    thread::sleep(Duration::from_millis(10));

    // 刚注册的条目不应该过期
    assert!(!manager.is_expired("sessions", 1));
}

#[test]
fn test_ttl_is_expired_after_time() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 1);

    thread::sleep(Duration::from_millis(10));

    // 等待过期
    thread::sleep(Duration::from_secs(2));

    // 过期后应该返回 true
    assert!(manager.is_expired("sessions", 1));
}

#[test]
fn test_ttl_is_expired_non_existent() {
    let manager = TtlManager::new();

    // 不存在的条目不应该被认为过期
    assert!(!manager.is_expired("nonexistent", 999));
}

#[test]
fn test_ttl_remove() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);

    thread::sleep(Duration::from_millis(10));

    assert!(manager.has_ttl("sessions", 1));

    manager.remove("sessions", 1);

    thread::sleep(Duration::from_millis(10));

    // 移除后不应该再有 TTL
    assert!(!manager.has_ttl("sessions", 1));
}

#[test]
fn test_ttl_remove_non_existent() {
    let manager = TtlManager::new();

    // 移除不存在的条目不应该panic
    manager.remove("nonexistent", 999);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 0);
}

#[test]
fn test_ttl_invalidate_table() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);
    manager.register("sessions", 2, 60);
    manager.register("sessions", 3, 60);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 3);

    manager.invalidate_table("sessions");

    thread::sleep(Duration::from_millis(10));

    // 失效表后所有条目都应该被移除
    assert_eq!(manager.len(), 0);
}

#[test]
fn test_ttl_invalidate_table_selective() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);
    manager.register("users", 1, 60);
    manager.register("sessions", 2, 60);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 3);

    manager.invalidate_table("sessions");

    thread::sleep(Duration::from_millis(10));

    // 只应该移除 sessions 表的条目
    assert_eq!(manager.len(), 1);
    assert!(manager.has_ttl("users", 1));
}

#[test]
fn test_ttl_cleanup_expired() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 1);
    manager.register("sessions", 2, 60);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 2);

    // 等待第一个条目过期
    thread::sleep(Duration::from_secs(2));

    manager.cleanup_expired();

    thread::sleep(Duration::from_millis(10));

    // 清理后应该只还剩一个条目
    assert_eq!(manager.len(), 1);
    assert!(manager.has_ttl("sessions", 2));
}

#[test]
fn test_ttl_cleanup_expired_all_expired() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 1);
    manager.register("sessions", 2, 1);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 2);

    // 等待所有条目过期
    thread::sleep(Duration::from_secs(2));

    manager.cleanup_expired();

    thread::sleep(Duration::from_millis(10));

    // 所有条目都应该被清理
    assert_eq!(manager.len(), 0);
}

#[test]
fn test_ttl_cleanup_expired_none_expired() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);
    manager.register("sessions", 2, 60);

    thread::sleep(Duration::from_millis(10));

    manager.cleanup_expired();

    thread::sleep(Duration::from_millis(10));

    // 没有过期的条目，数量应该保持不变
    assert_eq!(manager.len(), 2);
}

#[test]
fn test_ttl_multiple_keys_same_table() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);
    manager.register("sessions", 2, 60);
    manager.register("sessions", 3, 60);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 3);

    // 验证每个key都是活着的
    assert!(manager.is_alive("sessions", 1));
    assert!(manager.is_alive("sessions", 2));
    assert!(manager.is_alive("sessions", 3));
}

#[test]
fn test_ttl_same_key_different_tables() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);
    manager.register("users", 1, 60);

    thread::sleep(Duration::from_millis(10));

    assert_eq!(manager.len(), 2);

    // 相同的key在不同表中应该独立管理
    assert!(manager.is_alive("sessions", 1));
    assert!(manager.is_alive("users", 1));
}

#[test]
fn test_ttl_overwrite_existing() {
    let manager = TtlManager::new();

    manager.register("sessions", 1, 60);
    manager.register("sessions", 1, 120); // 覆盖之前的TTL

    thread::sleep(Duration::from_millis(10));

    // 应该只有一个条目
    assert_eq!(manager.len(), 1);

    // 条目应该是活着的
    assert!(manager.is_alive("sessions", 1));
}

#[test]
fn test_ttl_very_long_duration() {
    let manager = TtlManager::new();

    // 测试非常长的TTL（100年）
    manager.register("sessions", 1, 100 * 365 * 24 * 3600);

    thread::sleep(Duration::from_millis(10));

    // 应该能够处理长TTL而不溢出
    assert_eq!(manager.len(), 1);
    assert!(manager.is_alive("sessions", 1));
}

#[test]
fn test_ttl_very_large_ttl_secs() {
    let manager = TtlManager::new();

    // 测试可能导致溢出的超大TTL
    manager.register("sessions", 1, u64::MAX);

    thread::sleep(Duration::from_millis(10));

    // 应该回退到安全的默认值（100年）而不是panic
    assert_eq!(manager.len(), 1);
    assert!(manager.is_alive("sessions", 1));
}

#[test]
fn test_ttl_concurrent_access() {
    let manager = std::sync::Arc::new(TtlManager::new());
    let mut handles = vec![];

    for i in 0..10 {
        let manager_clone = manager.clone();
        let handle = thread::spawn(move || {
            for j in 0..100 {
                manager_clone.register("sessions", i * 100 + j, 60);
                thread::sleep(Duration::from_millis(1));
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }

    thread::sleep(Duration::from_millis(100));

    // 应该能够处理并发访问
    assert!(!manager.is_empty());
}

#[test]
fn test_ttl_shutdown_flag() {
    let manager = TtlManager::new();

    // 启动cleanup worker
    manager.register("sessions", 1, 60);

    thread::sleep(Duration::from_millis(100));

    // 调用shutdown
    manager.shutdown();

    thread::sleep(Duration::from_millis(100));

    // 验证不会panic，shutdown是安全的
    assert!(manager.has_ttl("sessions", 1));
}

#[test]
fn test_ttl_immediate_expiry_check() {
    let manager = TtlManager::new();

    // 注册非常短的TTL
    manager.register("sessions", 1, 1);

    thread::sleep(Duration::from_millis(10));

    // 立即检查应该还是活着的
    assert!(manager.is_alive("sessions", 1));
    assert!(!manager.is_expired("sessions", 1));
}

#[test]
fn test_ttl_rapid_register_remove() {
    let manager = TtlManager::new();

    for i in 0..100 {
        manager.register("sessions", i, 60);
        manager.remove("sessions", i);
    }

    thread::sleep(Duration::from_millis(100));

    // 快速注册和移除不应该导致内存泄漏
    assert_eq!(manager.len(), 0);
}
