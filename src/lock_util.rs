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
        tracing::error!(
            "Mutex 中毒（持锁线程 panic），降级恢复继续运行"
        );
        poisoned.into_inner()
    })
}

/// 容忍 std::sync::RwLock 中毒（读锁）
pub fn read_or_recover<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| {
        tracing::error!(
            "RwLock 读锁中毒（持锁线程 panic），降级恢复继续运行"
        );
        poisoned.into_inner()
    })
}

/// 容忍 std::sync::RwLock 中毒（写锁）
pub fn write_or_recover<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|poisoned| {
        tracing::error!(
            "RwLock 写锁中毒（持锁线程 panic），降级恢复继续运行"
        );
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
pub fn lock_err<T>(ctx: &'static str) -> impl FnOnce(std::sync::PoisonError<T>) -> crate::error::PksError {
    move |e| crate::error::PksError::Internal(format!("获取{}失败: {}", ctx, e))
}
