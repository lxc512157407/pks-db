//! lock_util.rs 专项覆盖测试
//!
//! 覆盖目标：lock_or_recover / read_or_recover / write_or_recover / lock_err
//! 正常路径 + 中毒恢复路径（通过 catch_unwind 制造中毒场景）。

use pks_db::lock_util::{lock_err, lock_or_recover, read_or_recover, write_or_recover};
use std::sync::{Mutex, RwLock};

// ─── lock_or_recover 正常路径 ───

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

// ─── lock_or_recover 中毒恢复路径 ───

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

    // Mutex 已中毒，lock_or_recover 应降级恢复而非 panic
    let guard = lock_or_recover(&m);
    assert_eq!(*guard, 0, "中毒后仍应恢复 guard 并访问数据");
}

#[test]
fn read_or_recover_recovers_from_poison() {
    let rw = std::sync::Arc::new(RwLock::new(55i32));
    let rw2 = rw.clone();

    let handle = std::thread::spawn(move || {
        let _guard = rw2.write().unwrap();
        panic!("故意中毒 RwLock");
    });
    let _ = handle.join();

    // 读锁中毒恢复
    let guard = read_or_recover(&rw);
    assert_eq!(*guard, 55, "中毒后读锁应恢复");
}

#[test]
fn write_or_recover_recovers_from_poison() {
    let rw = std::sync::Arc::new(RwLock::new(77i32));
    let rw2 = rw.clone();

    let handle = std::thread::spawn(move || {
        let _guard = rw2.write().unwrap();
        panic!("故意中毒 RwLock 写锁");
    });
    let _ = handle.join();

    // 写锁中毒恢复
    let guard = write_or_recover(&rw);
    assert_eq!(*guard, 77, "中毒后写锁应恢复");
}

// ─── lock_err ───

#[test]
fn lock_err_produces_internal_error() {
    use std::sync::PoisonError;

    let m = std::sync::Arc::new(Mutex::new(0i32));
    let m2 = m.clone();

    let handle = std::thread::spawn(move || {
        let _guard = m2.lock().unwrap();
        panic!("中毒");
    });
    let _ = handle.join();

    // 直接调用 lock_err 构造 PksError
    let result = m.lock().map_err(lock_err("测试锁"));
    assert!(result.is_err(), "中毒 Mutex 应产生错误");

    let err = result.unwrap_err();
    let err_str = format!("{err}");
    assert!(
        err_str.contains("测试锁"),
        "错误信息应包含上下文: {err_str}"
    );
}

#[test]
fn lock_err_returns_ok_on_non_poisoned() {
    let m = Mutex::new(123);
    // 未中毒的 Mutex 不触发 lock_err
    let result = m.lock().map_err(lock_err("正常锁"));
    assert!(result.is_ok(), "未中毒 Mutex 应正常获取锁");
    assert_eq!(*result.unwrap(), 123);
}

// ─── 中毒后可正常修改数据 ───

#[test]
fn write_or_recover_after_poison_allows_mutation() {
    let rw = std::sync::Arc::new(RwLock::new(1i32));
    let rw2 = rw.clone();

    let handle = std::thread::spawn(move || {
        let _g = rw2.write().unwrap();
        panic!("中毒");
    });
    let _ = handle.join();

    {
        let mut guard = write_or_recover(&rw);
        *guard = 999;
    }
    let guard = read_or_recover(&rw);
    assert_eq!(*guard, 999, "中毒恢复后应能修改数据");
}
