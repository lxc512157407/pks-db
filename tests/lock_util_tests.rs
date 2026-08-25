//! storage::lock_util 集成测试（铁律 16/17）。
//!
//! 覆盖 lock_or_recover / read_or_recover / write_or_recover / lock_err 四个公共函数。
//! 维度：正常分支（锁未中毒）+ 中毒恢复分支（持锁线程 panic）+ lock_err 错误映射 +
//! proptest 不变量。

use pks_db::lock_util::{lock_err, lock_or_recover, read_or_recover, write_or_recover};

use proptest::prelude::*;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

// =========================================================================
// 正常分支：锁未中毒，guard 可正常访问数据
// =========================================================================

/// lock_or_recover 在锁未中毒时返回可读写的 guard。
#[test]
fn lock_or_recover_returns_guard_when_unpoisoned() {
    // Arrange
    let m = Mutex::new(42i32);

    // Act
    let mut guard = lock_or_recover(&m);

    // Assert
    assert_eq!(*guard, 42);
    *guard = 100;
    assert_eq!(*guard, 100);
}

/// read_or_recover 在锁未中毒时返回只读 guard。
#[test]
fn read_or_recover_returns_guard_when_unpoisoned() {
    // Arrange
    let lock = RwLock::new("hello".to_string());

    // Act
    let guard = read_or_recover(&lock);

    // Assert
    assert_eq!(&*guard, "hello");
}

/// write_or_recover 在锁未中毒时返回可写 guard。
#[test]
fn write_or_recover_returns_guard_when_unpoisoned() {
    // Arrange
    let lock = RwLock::new(vec![1, 2, 3]);

    // Act
    let mut guard = write_or_recover(&lock);
    guard.push(4);

    // Assert
    assert_eq!(&*guard, &[1, 2, 3, 4]);
}

/// 多次获取同一未中毒锁应交替等待（验证无死锁）。
#[test]
fn lock_or_recover_multiple_acquires_no_deadlock() {
    // Arrange
    let m = Mutex::new(0u32);

    // Act — 连续两次获取/释放
    {
        let mut g1 = lock_or_recover(&m);
        *g1 = 1;
    }
    {
        let mut g2 = lock_or_recover(&m);
        *g2 += 10;
    }

    // Assert
    let g3 = lock_or_recover(&m);
    assert_eq!(*g3, 11);
}

// =========================================================================
// 中毒恢复分支：持锁线程 panic 制造中毒，降级恢复后仍可访问数据
// =========================================================================

/// 辅助函数：在子线程中获取锁后 panic，制造 Mutex 中毒。
fn poison_mutex<T: Send + 'static>(value: T) -> Arc<Mutex<T>> {
    let m = Arc::new(Mutex::new(value));
    let m2 = Arc::clone(&m);
    let handle = thread::spawn(move || {
        let _guard = m2.lock().unwrap();
        panic!("故意中毒 Mutex");
    });
    // 确认子线程确实 panic（否则锁未中毒）
    let join_result = handle.join();
    assert!(join_result.is_err(), "子线程应 panic 以制造 Mutex 中毒");
    m
}

/// lock_or_recover 在 Mutex 中毒时降级恢复，仍返回 guard。
#[test]
fn lock_or_recover_recovers_from_poisoned_mutex() {
    // Arrange — 制造中毒
    let m = poison_mutex(99i64);

    // Act — 中毒锁上调用 lock_or_recover
    let guard = lock_or_recover(&m);

    // Assert — 降级恢复，数据仍可读
    assert_eq!(*guard, 99);
}

/// lock_or_recover 在 Mutex 中毒后仍可写入。
#[test]
fn lock_or_recover_poisoned_mutex_allows_mutation() {
    // Arrange
    let m = poison_mutex(String::from("original"));

    // Act
    let mut guard = lock_or_recover(&m);
    guard.push_str("_recovered");

    // Assert
    assert_eq!(&*guard, "original_recovered");
}

/// read_or_recover 在 RwLock 读锁中毒时降级恢复。
#[test]
fn read_or_recover_recovers_from_poisoned_rwlock() {
    // Arrange — 制造 RwLock 中毒（写锁 panic）
    let lock = Arc::new(RwLock::new(vec![10, 20]));
    let lock2 = Arc::clone(&lock);
    let handle = thread::spawn(move || {
        let _guard = lock2.write().unwrap();
        panic!("故意中毒 RwLock");
    });
    assert!(handle.join().is_err());

    // Act — 中毒后读
    let guard = read_or_recover(&lock);

    // Assert
    assert_eq!(&*guard, &vec![10, 20]);
}

/// write_or_recover 在 RwLock 写锁中毒时降级恢复。
#[test]
fn write_or_recover_recovers_from_poisoned_rwlock() {
    // Arrange — 制造 RwLock 中毒
    let lock = Arc::new(RwLock::new(500u32));
    let lock2 = Arc::clone(&lock);
    let handle = thread::spawn(move || {
        let _guard = lock2.write().unwrap();
        panic!("故意中毒 RwLock 写锁");
    });
    assert!(handle.join().is_err());

    // Act — 中毒后写
    let mut guard = write_or_recover(&lock);
    *guard = 999;

    // Assert
    assert_eq!(*guard, 999);
}

/// 中毒后多次恢复应一致工作（中毒状态持久）。
#[test]
fn lock_or_recover_multiple_recovers_after_poison() {
    // Arrange
    let m = poison_mutex(0u32);

    // Act — 中毒后连续两次恢复
    {
        let mut g = lock_or_recover(&m);
        *g = 7;
    }
    {
        let mut g = lock_or_recover(&m);
        *g += 3;
    }

    // Assert
    let g = lock_or_recover(&m);
    assert_eq!(*g, 10);
}

// =========================================================================
// lock_err 错误映射
// =========================================================================

/// lock_err 将 PoisonError 映射为 PksError::Internal，消息含 ctx。
#[test]
fn lock_err_maps_poison_to_internal_error_with_context() {
    // Arrange — 制造中毒
    let m = poison_mutex(0i32);

    // Act — 使用 lock_err 作为 map_err 闭包
    let result = m.lock().map_err(lock_err("测试数据锁"));

    // Assert
    let err = result.expect_err("中毒锁应返回 Err");
    let msg = format!("{}", err);
    assert!(msg.contains("测试数据锁"), "错误消息应包含 ctx: {}", msg);
}

/// lock_err 对 RwLock 写锁中毒同样有效。
#[test]
fn lock_err_maps_rwlock_poison_to_internal_error() {
    // Arrange
    let lock = Arc::new(RwLock::new(0u64));
    let lock2 = Arc::clone(&lock);
    thread::spawn(move || {
        let _g = lock2.write().unwrap();
        panic!();
    })
    .join()
    .unwrap_err();

    // Act
    let result = lock.write().map_err(lock_err("RwLock写锁"));

    // Assert
    let err = result.expect_err("中毒应返回 Err");
    assert!(format!("{}", err).contains("RwLock写锁"));
}

/// lock_err 返回的 PksError 消息包含失败描述。
#[test]
fn lock_err_error_message_contains_failure_indicator() {
    // Arrange
    let m = poison_mutex(());

    // Act
    let err = m.lock().map_err(lock_err("ctx")).unwrap_err();

    // Assert — PksError::Internal 格式化包含 "失败"
    let msg = format!("{}", err);
    assert!(
        msg.contains("失败") || msg.contains("Failed") || msg.contains("failed") || msg.contains("poison"),
        "消息应含失败/poison 指示: {}",
        msg
    );
}

// =========================================================================
// proptest 不变量
// =========================================================================

proptest! {
    /// 不变量：lock_or_recover 在未中毒时返回的 guard 值恒等于初始值。
    #[test]
    fn prop_lock_or_recover_preserves_value(val in -10000i32..10000) {
        let m = Mutex::new(val);
        let guard = lock_or_recover(&m);
        prop_assert_eq!(*guard, val);
    }

    /// 不变量：lock_err 返回的错误消息恒包含 ctx 字符串。
    #[test]
    fn prop_lock_err_message_contains_ctx(
        val in -100i32..100,
    ) {
        let m = poison_mutex(val);
        let err = m.lock().map_err(lock_err("ctx_marker")).unwrap_err();
        let msg = format!("{}", err);
        prop_assert!(
            msg.contains("ctx_marker"),
            "lock_err 消息应包含 ctx: {}",
            msg
        );
    }

    /// 不变量：中毒后恢复的 guard 值仍等于 panic 前写入的值。
    #[test]
    fn prop_recover_after_poison_preserves_value(val in 0u32..10000) {
        // panic 前不修改值，中毒后恢复应读到原值
        let m = poison_mutex(val);
        let guard = lock_or_recover(&m);
        prop_assert_eq!(*guard, val);
    }
}

// ==================== 从 lock_util_coverage_tests.rs 合并的测试 ====================

#[test]
fn lock_or_recover_normal_path() {
    let m = Mutex::new(42);
    let guard = lock_or_recover(&m);
    assert_eq!(*guard, 42, "应获取到 Mutex 内部值");
}

#[test]
fn read_or_recover_normal_path() {
    let rw = RwLock::new(100);
    let guard = read_or_recover(&rw);
    assert_eq!(*guard, 100, "应获取到 RwLock 读锁值");
}

#[test]
fn write_or_recover_normal_path() {
    let rw = RwLock::new(200);
    let guard = write_or_recover(&rw);
    assert_eq!(*guard, 200, "应获取到 RwLock 写锁值");
}

#[test]
fn lock_or_recover_recovers_from_poison() {
    let m = std::sync::Arc::new(Mutex::new(0i32));
    let m2 = m.clone();

    // 在子线程中持锁 panic 制造中毒
    let handle = std::thread::spawn(move || {
        let _guard = m2.lock().unwrap();
        panic!("故意中毒");
    });

    let _ = handle.join();

    // 恢复后应能获取锁（lock_or_recover 降级恢复；裸 lock 对中毒锁永远 Err，
    // 该测试原误用 m.lock() 出生即红——历史盲区测试首次真跑暴露）
    let guard = lock_or_recover(&m);
    assert_eq!(*guard, 0);
}

#[test]
fn read_or_recover_recovers_from_poison() {
    let rw = std::sync::Arc::new(RwLock::new(55i32));
    let rw2 = rw.clone();

    let handle = std::thread::spawn(move || {
        let _guard = rw2.write().unwrap();
        panic!("故意中毒 RwLock");
    });

    // 等待线程完成并panic
    let _ = handle.join();

    // 现在尝试读操作应通过read_or_recover恢复
    let value = read_or_recover(&rw);
    assert_eq!(*value, 55);
}

#[test]
fn write_or_recover_recovers_from_poison() {
    let rw = std::sync::Arc::new(RwLock::new(77i32));
    let rw2 = rw.clone();

    let handle = std::thread::spawn(move || {
        let _guard = rw2.write().unwrap();
        panic!("故意中毒 RwLock 写锁");
    });

    // 等待线程完成并panic
    let _ = handle.join();

    // 现在尝试写操作应通过write_or_recover恢复
    let mut value = write_or_recover(&rw);
    assert_eq!(*value, 77);
    *value = 90;
}

#[test]
fn lock_err_produces_internal_error() {
    use pks_db::lock_util::lock_err;

    let m = std::sync::Arc::new(Mutex::new(0i32));
    let m2 = m.clone();

    let handle = std::thread::spawn(move || {
        let _guard = m2.lock().unwrap();
        panic!("中毒");
    });

    let _ = handle.join();

    // 中毒后的Mutex应返回内部错误
    let result = m.lock().map_err(lock_err("中毒锁"));
    assert!(result.is_err());
}

#[test]
fn lock_err_returns_ok_on_non_poisoned() {
    let m = Mutex::new(123);
    // 未中毒的 Mutex 不触发 lock_err
    let result = m.lock().map_err(lock_err("正常锁"));
    assert!(result.is_ok(), "未中毒 Mutex 应正常获取锁");
    assert_eq!(*result.unwrap(), 123);
}

#[test]
fn write_or_recover_after_poison_allows_mutation() {
    let rw = std::sync::Arc::new(RwLock::new(1i32));
    let rw2 = rw.clone();

    let handle = std::thread::spawn(move || {
        let _g = rw2.write().unwrap();
        panic!("中毒");
    });

    let _ = handle.join();

    // 恢复后应允许修改值
    let mut w = write_or_recover(&rw);
    assert_eq!(*w, 1);
    *w = 200;
    assert_eq!(*w, 200);
}
