//! 事务感知的表级锁（并发隔离基础设施）
//!
//! 为三大并发 bug 修复提供统一锁原语：
//! - **PK 插入 TOCTOU**：check-then-write 临界区纳入表写锁。
//! - **脏读（表级 2PL → Read Committed）**：写事务持写锁到 COMMIT/ROLLBACK，
//!   SELECT 持读锁；读写互斥消除运行期脏读。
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

impl Default for LockState {
    fn default() -> Self {
        Self {
            txn_writer: None,
            txn_readers: HashSet::new(),
            autocommit_writer: false,
            autocommit_readers: 0,
        }
    }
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
    pub fn try_write_for(
        self: &Arc<Self>,
        txn_id: Option<&str>,
        timeout: Duration,
    ) -> Result<TableWriteGuard, LockTimeout> {
        let key = txn_id.map(|s| s.to_string());
        let mut state = self.state.lock().unwrap();
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let free = state.txn_writer.is_none()
                && state.txn_readers.is_empty()
                && !state.autocommit_writer
                && state.autocommit_readers == 0;
            if free {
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
            let (s, _) = self.cv.wait_timeout(state, deadline - now).unwrap();
            state = s;
        }
    }

    /// 获取读锁（阻塞至成功或超时）。
    ///
    /// 语义：与写锁互斥；但若当前显式事务已持该表写锁（自跳过）则不阻塞、
    /// 不自死锁（write-through 存储天然支持事务内读到自己写入）。自动提交读
    /// 与任何写互斥，但与其他读共享。
    pub fn try_read_for(
        self: &Arc<Self>,
        txn_id: Option<&str>,
        timeout: Duration,
    ) -> Result<TableReadGuard, LockTimeout> {
        let key = txn_id.map(|s| s.to_string());
        let mut state = self.state.lock().unwrap();
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let can_read = match &key {
                Some(id) => {
                    // 显式事务读：无任何自动提交写，且写者为空或写者就是自己
                    !state.autocommit_writer
                        && match &state.txn_writer {
                            None => true,
                            Some(w) => w == id, // 自跳过
                        }
                }
                None => {
                    // 自动提交读：与任何写互斥
                    state.txn_writer.is_none() && !state.autocommit_writer
                }
            };
            if can_read {
                match &key {
                    Some(id) => {
                        state.txn_readers.insert(id.clone());
                    }
                    None => state.autocommit_readers += 1,
                }
                return Ok(TableReadGuard {
                    lock: Arc::clone(self),
                    txn_id: key,
                    released: false,
                });
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Err(LockTimeout);
            }
            let (s, _) = self.cv.wait_timeout(state, deadline - now).unwrap();
            state = s;
        }
    }

    fn release_write(&self, txn_id: &Option<String>) {
        let mut state = self.state.lock().unwrap();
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
        let mut state = self.state.lock().unwrap();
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
        write!(f, "获取表锁超时（疑似死锁或长事务阻塞）")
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
    fn write_blocks_concurrent_read() {
        // 写者持锁期间，读者必须等待
        let lock = Arc::new(TxnTableLock::new());
        let _w = lock
            .try_write_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        // 读应超时（写未释放）
        let r = lock.try_read_for(Some("t2"), Duration::from_millis(100));
        assert!(r.is_err(), "读必须被写阻塞");
    }

    #[test]
    fn read_self_skip_when_same_txn() {
        // 同一事务持写锁后，自己读同表应自跳过（不阻塞、不自死锁）
        let lock = Arc::new(TxnTableLock::new());
        let _w = lock
            .try_write_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        let _r = lock
            .try_read_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        // 若不自跳过，上面会超时 panic
    }

    #[test]
    fn shared_reads_concurrent() {
        // 多个事务可并发读
        let lock = Arc::new(TxnTableLock::new());
        let _r1 = lock
            .try_read_for(Some("t1"), Duration::from_secs(1))
            .unwrap();
        let _r2 = lock
            .try_read_for(Some("t2"), Duration::from_secs(1))
            .unwrap();
        // 两个读同时持有，写应被阻塞
        let w = lock.try_write_for(Some("t3"), Duration::from_millis(100));
        assert!(w.is_err(), "写必须被并发读阻塞");
    }

    #[test]
    fn autocommit_write_blocks_read() {
        let lock = Arc::new(TxnTableLock::new());
        let _w = lock.try_write_for(None, Duration::from_secs(1)).unwrap();
        let r = lock.try_read_for(None, Duration::from_millis(100));
        assert!(r.is_err());
    }

    #[test]
    fn concurrent_autocommit_reads_shared() {
        // 多个自动提交读可并发（共享）
        let lock = Arc::new(TxnTableLock::new());
        let _r1 = lock.try_read_for(None, Duration::from_secs(1)).unwrap();
        let _r2 = lock.try_read_for(None, Duration::from_secs(1)).unwrap();
        // 写被两个读阻塞
        let w = lock.try_write_for(None, Duration::from_millis(100));
        assert!(w.is_err(), "两个自动提交读期间写应被阻塞");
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
        let r = lock2.try_read_for(Some("t2"), Duration::from_secs(2));
        h.join().unwrap();
        assert!(r.is_ok(), "跨线程释放后读者应能获取锁");
    }
}
