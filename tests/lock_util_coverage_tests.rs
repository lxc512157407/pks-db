//! lock_util 锁中毒恢复工具覆盖测试
//!
//! 覆盖 `src/lock_util.rs` 全部 pub API：
//!   - `lock_or_recover(&Mutex<T>)` — Mutex 中毒恢复
//!   - `read_or_recover(&RwLock<T>)` — RwLock 读锁中毒恢复
//!   - `write_or_recover(&RwLock<T>)` — RwLock 写锁中毒恢复
//!   - `lock_err(ctx)` — 统一锁错误 map_err 辅助函数
//!
//! 覆盖维度：
//!   1. 正常锁获取（无中毒）——返回 guard
//!   2. Poison 后恢复——不 panic，返回 guard
//!   3. guard 可读取/修改内部数据
//!   4. lock_err 返回闭包的正确错误格式

use pks_db::lock_util::{lock_err, lock_or_recover, read_or_recover, write_or_recover};
use pks_db::PksError;
use std::sync::{Mutex, RwLock};

// =============================================================================
// 一、lock_or_recover — Mutex
// =============================================================================

/// 正常 Mutex 加锁返回 guard，可读写内部数据。
#[test]
fn lock_or_recover_normal_returns_guard() {
    let m = Mutex::new(42u32);
    let guard = lock_or_recover(&m);
    assert_eq!(*guard, 42);
}

/// Mutex 中毒后恢复（不 panic），返回 guard 可访问内部数据。
#[test]
fn lock_or_recover_poisoned_recovers() {
    let m = Mutex::new("data".to_string());
    // 故意 poison
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = m.lock().unwrap();
        panic!("intentional poison");
    }));
    // 验证已中毒
    assert!(m.is_poisoned());
    // 恢复不 panic
    let guard = lock_or_recover(&m);
    assert_eq!(*guard, "data");
}

// =============================================================================
// 二、read_or_recover — RwLock 读锁
// =============================================================================

/// 正常读锁返回 guard。
#[test]
fn read_or_recover_normal_returns_guard() {
    let rw = RwLock::new(100u64);
    let guard = read_or_recover(&rw);
    assert_eq!(*guard, 100);
}

/// 读锁在写锁中毒后仍可恢复（RwLock 中毒影响所有访问者）。
#[test]
fn read_or_recover_after_write_poison_recovers() {
    let rw = RwLock::new("rw_data".to_string());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = rw.write().unwrap();
        panic!("intentional poison during write");
    }));
    assert!(rw.is_poisoned());
    let guard = read_or_recover(&rw);
    assert_eq!(*guard, "rw_data");
}

// =============================================================================
// 三、write_or_recover — RwLock 写锁
// =============================================================================

/// 正常写锁返回 guard 可修改内部数据。
#[test]
fn write_or_recover_normal_mutation_works() {
    let rw = RwLock::new(vec![1, 2]);
    let mut guard = write_or_recover(&rw);
    guard.push(3);
    drop(guard);
    assert_eq!(*rw.read().unwrap(), vec![1, 2, 3]);
}

/// 写锁中毒后恢复不 panic。
#[test]
fn write_or_recover_poisoned_recovers() {
    let rw = RwLock::new(0u32);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = rw.write().unwrap();
        panic!("intentional poison");
    }));
    assert!(rw.is_poisoned());
    let guard = write_or_recover(&rw);
    assert_eq!(*guard, 0);
}

// =============================================================================
// 四、lock_err
// =============================================================================

/// lock_err 返回闭包：Ok 不变，PoisonError → PksError::Internal。
#[test]
fn lock_err_maps_ok_through() {
    let m: Mutex<i32> = Mutex::new(1);
    let result = m.lock().map_err(lock_err("测试锁"));
    assert!(result.is_ok());
    assert_eq!(*result.unwrap(), 1);
}

/// lock_err 的 Context 出现在错误消息中。
#[test]
fn lock_err_context_in_error_message() {
    let m: Mutex<i32> = Mutex::new(0);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = m.lock().unwrap();
        panic!("poison mutex");
    }));
    // lock_err 的类型参数由 map_err 推断为 MutexGuard<'_, i32>
    let result = m.lock().map_err(lock_err("图索引锁"));
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("图索引锁"), "错误消息应包含 context: {}", msg);
}
