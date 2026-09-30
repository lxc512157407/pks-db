//! 锁中毒恢复工具
//!
//! 提供 `lock_or_recover` 函数，统一处理 `std::sync::Mutex` / `RwLock` 中毒场景。
//! 中毒时记录 error 日志后恢复 guard（降级可用），避免级联 panic。
//!
//! 使用方式：
//! ```ignore
//! use crate::lock_util::lock_or_recover;
//!
//! let guard = lock_or_recover(&self.writer);
//! ```

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// 容忍 std::sync::Mutex 中毒：记录告警后返回内部 guard
///
/// 中毒表示某线程在持锁期间 panic，数据可能处于不一致状态。
/// 降级运行（而非级联 panic）是数据库引擎的合理策略——引擎应尽可能保持可用。
pub fn lock_or_recover<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| {
        tracing::error!("mutex poisoned by panicking thread, recovered to keep running");
        poisoned.into_inner()
    })
}

/// 容忍 std::sync::RwLock 中毒（读锁）
pub fn read_or_recover<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| {
        tracing::error!("rwlock read lock poisoned by panicking thread, recovered to keep running");
        poisoned.into_inner()
    })
}

/// 容忍 std::sync::RwLock 中毒（写锁）
pub fn write_or_recover<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|poisoned| {
        tracing::error!("rwlock write lock poisoned by panicking thread, recovered to keep running");
        poisoned.into_inner()
    })
}

/// B60: 统一锁错误 map_err 辅助函数（铁律 22）
///
/// 消除全项目 66 处 `map_err(|e| PksError::Internal(format!("获取XX锁失败: {}", e)))` 重复。
/// 用法：
/// ```ignore
/// use crate::lock_util::lock_err;
/// let guard = self.data.write().map_err(lock_err("图索引锁"))?;
/// ```
pub fn lock_err<T>(
    ctx: &'static str,
) -> impl FnOnce(std::sync::PoisonError<T>) -> crate::error::PksError {
    move |e| crate::error::PksError::Internal(format!("failed to acquire {}: {}", ctx, e))
}

// ────────────────── 覆盖测试（原零测试模块）──────────────────

#[cfg(test)]
mod lock_util_tests {
    use super::*;

    /// 构造中毒锁：起线程持锁 panic，join 吞掉 panic 结果（Arc 经 deref coercion 当 &Mutex 用）
    fn poison_mutex() -> std::sync::Arc<Mutex<Vec<i32>>> {
        let m = std::sync::Arc::new(Mutex::new(vec![1, 2, 3]));
        let inner = std::sync::Arc::clone(&m);
        let _ = std::thread::spawn(move || {
            let _g = inner.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        m
    }

    fn poison_rwlock() -> std::sync::Arc<RwLock<Vec<i32>>> {
        let m = std::sync::Arc::new(RwLock::new(vec![1, 2, 3]));
        let inner = std::sync::Arc::clone(&m);
        let _ = std::thread::spawn(move || {
            let _g = inner.write().unwrap();
            panic!("poison the rwlock");
        })
        .join();
        m
    }

    /// lock_or_recover 正常路径：未中毒直接加锁
    #[test]
    fn lock_or_recover_normal_path() {
        let m = Mutex::new(42);
        let mut g = lock_or_recover(&m);
        assert_eq!(*g, 42);
        *g += 1;
        assert_eq!(*g, 43);
    }

    /// lock_or_recover 中毒恢复：guard 可用且数据保持（降级运行）
    #[test]
    fn lock_or_recover_poisoned_recovers() {
        let m = poison_mutex();
        {
            let mut g = lock_or_recover(&m);
            g.push(4);
        }
        // 二次加锁也正常（中毒状态不级联 panic）
        let g = lock_or_recover(&m);
        assert_eq!(*g, vec![1, 2, 3, 4]);
    }

    /// read_or_recover 中毒恢复
    #[test]
    fn read_or_recover_poisoned() {
        let m = poison_rwlock();
        let g = read_or_recover(&m);
        assert_eq!(*g, vec![1, 2, 3]);
    }

    /// write_or_recover 中毒恢复
    #[test]
    fn write_or_recover_poisoned() {
        let m = poison_rwlock();
        let mut g = write_or_recover(&m);
        g.push(9);
        assert_eq!(*g, vec![1, 2, 3, 9]);
    }

    /// lock_err：统一错误映射（铁律 22——ctx 进消息、PoisonError 链保持）
    #[test]
    fn lock_err_maps_to_internal() {
        let m = poison_mutex();
        let err = m.lock().map_err(lock_err("图索引锁")).unwrap_err();
        match err {
            crate::error::PksError::Internal(msg) => {
                assert!(msg.contains("failed to acquire 图索引锁"), "消息含 ctx: {msg}");
            }
            other => panic!("应为 Internal，实际 {other:?}"),
        }
    }
}
