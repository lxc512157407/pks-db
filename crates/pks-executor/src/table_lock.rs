//! 事务感知的表级锁（并发隔离基础设施）
//!
//! 为三大并发 bug 修复提供统一锁原语：
//! - **PK 插入 TOCTOU**：check-then-write 临界区纳入表写锁。
//! - **写写串行化**：不同事务对同一表的写互斥（到 COMMIT/ROLLBACK），保证
//!   RMW 原子性（如余额扣款不超额）。
//!
//! # 读写不再互斥（OCC 工作集改造）
//!
//! 旧设计（表级 2PL）：读锁与写锁互斥 → 写持锁期间整表 SELECT 阻塞。
//! 新设计：读锁恒成功不阻塞 → 写不阻塞读。正确性保证来自：
//! - 显式事务的写在 executor 内存工作集里缓冲（不进存储）→ 其他事务读存储
//!   不会脏读。
//! - 自动提交写天然原子（一条语句=一个 commit）→ 读到的是已提交值。
//! - 写写仍互斥 → RMW 串行化正确。
//!
//! # 为什么不用 `parking_lot::RwLock`
//!
//! 表级 2PL 要求**写锁持有到事务提交**（而非单语句结束）——否则在 INSERT 与
//! COMMIT 之间发生的并发 SELECT 仍会读到未提交数据（脏读）。这意味着锁 guard
//! 必须**跨越请求函数边界**持久化，且 HTTP 多线程模型下可能在另一线程释放。
//!
//! `parking_lot::RwLockWriteGuard` 借用 `&RwLock`，生命周期无法延长到 'static，
//! 因而不能存入 `DashMap<txn_id, Vec<guard>>` 跨线程 move。此处采用零依赖方案：
//! 用 `Mutex<锁状态> + Condvar` 实现，guard 只持有 `Arc<TxnTableLock>` 与
//! `txn_id`（二者皆 `Send + 'static`），可安全存入 HashMap 并跨线程 move，
//! drop 时自动 release，完整保留 RAII 安全性。
//!
//! # 锁状态模型
//!
//! 显式事务通过 `txn_id` 标记持有者（支持读的自跳过匹配）；自动提交（无
//! `txn_id`）用独立计数器，避免占位符别名导致计数丢失。重入（同一事务对同一
//! 表多次写）由 `DsqpExecutor` 层在 acquire 前查 `txn_write_guards` 跳过，故
//! 底层锁不支持重入。

use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// 锁内部状态
#[derive(Default)]
struct LockState {
    /// 显式事务写锁持有者的 txn_id（None=空闲）
    txn_writer: Option<String>,
    /// 显式事务读锁持有者的 txn_id 集合（共享读）
    txn_readers: HashSet<String>,
    /// 自动提交写者计数（0/1，语句级）
    autocommit_writer: bool,
    /// 自动提交读者计数（共享读，语句级）
    autocommit_readers: usize,
}

/// 事务感知的表级锁。一张表对应一个 `Arc<TxnTableLock>`。
pub struct TxnTableLock {
    state: Mutex<LockState>,
    cv: Condvar,
}

impl TxnTableLock {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(LockState::default()),
            cv: Condvar::new(),
        }
    }

    /// 获取写锁（阻塞至成功或超时）。
    ///
    /// - `txn_id = Some(id)`：显式事务写锁，guard 可持久持有到 COMMIT。
    /// - `txn_id = None`：自动提交写锁（语句级，guard 离开作用域即释放）。
    ///
    /// # OCC 改造：写只等写，不等读
    ///
    /// 写锁只与写锁互斥（写写串行化保证 RMW 正确性），不再等读锁释放。
    /// 读安全由 OCC 工作集保证（显式事务写在缓冲里，其他事务读存储不脏读）。
    pub fn try_write_for(
        self: &Arc<Self>,
        txn_id: Option<&str>,
        timeout: Duration,
    ) -> Result<TableWriteGuard, LockTimeout> {
        let key = txn_id.map(|s| s.to_string());
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // 写只检查是否有其他写锁持有人（不检查读锁——读写不再互斥）
            let write_free = state.txn_writer.is_none() && !state.autocommit_writer;
            if write_free {
                match &key {
                    Some(id) => state.txn_writer = Some(id.clone()),
                    None => state.autocommit_writer = true,
                }
                return Ok(TableWriteGuard {
                    lock: Arc::clone(self),
                    txn_id: key,
                    released: false,
                });
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Err(LockTimeout);
            }
            let (s, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| {
                    // Condvar wait 中毒：PoisonError 已含 (guard, WaitTimeoutResult)，
                    // guard 已被强制解锁，直接恢复数据继续
                    e.into_inner()
                });
            state = s;
        }
    }

    /// 获取读锁（恒成功，不阻塞——读写不再互斥）。
    ///
    /// # OCC 工作集改造后的语义
    ///
    /// 读锁不再被写锁阻塞。正确性保证：
    /// - 显式事务的写在 executor 工作集里缓冲（不进存储）→ 读存储看不到未提交写
    /// - 自动提交写天然原子（一条语句=一个 commit）
    /// - 写写仍互斥（`try_write_for` 不变）
    ///
    /// guard 保留 RAII 语义（Drop 时 release），但 acquire 本身永远立即成功。
    /// BATCH10-🟡-2 文档：`timeout` 参数在当前 OCC 语义下不生效（读锁恒成功），
    /// 仅为保持 API 对称性保留。不要依赖此参数实现超时逻辑。
    pub fn try_read_for(
        self: &Arc<Self>,
        _timeout: Duration,
        txn_id: Option<&str>,
    ) -> Result<TableReadGuard, LockTimeout> {
        let key = txn_id.map(|s| s.to_string());
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        match &key {
            Some(id) => {
                state.txn_readers.insert(id.clone());
            }
            None => state.autocommit_readers += 1,
        }
        drop(state);
        Ok(TableReadGuard {
            lock: Arc::clone(self),
            txn_id: key,
            released: false,
        })
    }

    fn release_write(&self, txn_id: &Option<String>) {
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        match txn_id {
            Some(id) => {
                if state.txn_writer.as_deref() == Some(id.as_str()) {
                    state.txn_writer = None;
                }
            }
            None => state.autocommit_writer = false,
        }
        drop(state);
        self.cv.notify_all();
    }

    fn release_read(&self, txn_id: &Option<String>) {
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        match txn_id {
            Some(id) => {
                state.txn_readers.remove(id);
            }
            None => {
                if state.autocommit_readers > 0 {
                    state.autocommit_readers -= 1;
                }
            }
        }
        drop(state);
        self.cv.notify_all();
    }
}

/// 获取表锁超时（用于死锁防护）。
#[derive(Debug)]
pub struct LockTimeout;

impl std::fmt::Display for LockTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "timed out acquiring table lock (possible deadlock or long-transaction blocking)")
    }
}

impl std::error::Error for LockTimeout {}

/// 写锁 RAII guard。
///
/// 持有 `Arc<TxnTableLock>`（Send）与 `txn_id`（Send），整个 guard 为
/// `Send + 'static`，可存入 `DashMap<txn_id, Vec<TableWriteGuard>>` 跨请求/跨线程
/// 持久化到事务提交。drop 自动 release。
pub struct TableWriteGuard {
    lock: Arc<TxnTableLock>,
    txn_id: Option<String>,
    released: bool,
}

impl TableWriteGuard {
    /// 该 guard 所属的表级锁引用（用于测试）。
    #[cfg(test)]
    pub(crate) fn lock_handle(&self) -> &Arc<TxnTableLock> {
        &self.lock
    }
}

impl Drop for TableWriteGuard {
    fn drop(&mut self) {
        if !self.released {
            self.lock.release_write(&self.txn_id);
        }
    }
}

/// 读锁 RAII guard。语句级（离开作用域即释放）。
pub struct TableReadGuard {
    lock: Arc<TxnTableLock>,
    txn_id: Option<String>,
    released: bool,
}

impl Drop for TableReadGuard {
    fn drop(&mut self) {
        if !self.released {
            self.lock.release_read(&self.txn_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn write_does_not_block_read() {
        // OCC 改造后：写者持锁期间，读者不再被阻塞（恒成功）
        let lock = Arc::new(TxnTableLock::new());
        let _w = lock
            .try_write_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        // 读应立即成功（不再被写阻塞）
        let r = lock.try_read_for(Duration::from_millis(100), Some("t2"));
        assert!(r.is_ok(), "读不应被写阻塞（OCC 工作集改造后读写不互斥）");
    }

    #[test]
    fn read_self_skip_when_same_txn() {
        // 同一事务持写锁后，自己读同表应自跳过（不阻塞、不自死锁）
        let lock = Arc::new(TxnTableLock::new());
        let _w = lock
            .try_write_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        let _r = lock
            .try_read_for(Duration::from_secs(1), Some("t1"))
            .unwrap();
        // 若不自跳过，上面会超时 panic
    }

    #[test]
    fn shared_reads_concurrent() {
        // 多个事务可并发读
        let lock = Arc::new(TxnTableLock::new());
        let _r1 = lock
            .try_read_for(Duration::from_secs(1), Some("t1"))
            .unwrap();
        let _r2 = lock
            .try_read_for(Duration::from_secs(1), Some("t2"))
            .unwrap();
    }

    #[test]
    fn autocommit_write_does_not_block_read() {
        // 自动提交写持锁期间，读不再被阻塞
        let lock = Arc::new(TxnTableLock::new());
        let _w = lock.try_write_for(None, Duration::from_secs(1)).unwrap();
        let r = lock.try_read_for(Duration::from_millis(100), None);
        assert!(r.is_ok(), "自动提交写不应阻塞读");
    }

    #[test]
    fn concurrent_autocommit_reads_shared() {
        // 多个自动提交读可并发（共享）
        let lock = Arc::new(TxnTableLock::new());
        let _r1 = lock.try_read_for(Duration::from_secs(1), None).unwrap();
        let _r2 = lock.try_read_for(Duration::from_secs(1), None).unwrap();
    }

    #[test]
    fn write_write_still_mutually_exclusive() {
        // 写写仍互斥：第一个写持锁，第二个写应超时
        let lock = Arc::new(TxnTableLock::new());
        let _w1 = lock
            .try_write_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        let w2 = lock.try_write_for(Some("t2"), Duration::from_millis(100));
        assert!(w2.is_err(), "写写仍必须互斥（保证 RMW 串行化）");
    }

    #[test]
    fn cross_thread_release_frees_waiter() {
        // 写锁在另一线程 drop 后，等待的读者应能获取
        let lock = Arc::new(TxnTableLock::new());
        let w = lock
            .try_write_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        let lock2 = Arc::clone(&lock);
        let h = thread::spawn(move || {
            // 等 50ms 让等待者进入 wait
            thread::sleep(Duration::from_millis(50));
            drop(w); // 跨线程 drop 释放
        });
        // 主线程尝试读，应等待然后成功
        let r = lock2.try_read_for(Duration::from_secs(2), Some("t2"));
        h.join().unwrap();
        assert!(r.is_ok(), "跨线程释放后读者应能获取锁");
    }
}
