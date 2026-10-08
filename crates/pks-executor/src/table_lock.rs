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
    /// plan53 §2.2 快车道：显式事务写持有者的**写集 key 集合**（随持有登记，
    /// 释放清空）。None 集合=持有者未提供 key（旧调用面），等待者照旧排队。
    txn_writer_keys: Option<HashSet<i64>>,
    /// 快车道并行持有者（txn_id → 写集 key 集）：与 txn_writer 并存，各自
    /// key 集两两无交集（进场时判定）；与后续排队者/自动提交写互斥。
    fastlane_writers: std::collections::HashMap<String, Option<HashSet<i64>>>,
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
        self.try_write_for_keys(txn_id, timeout, None)
    }

    /// plan53 §2.2 快车道（2026-10-08）：带写集 key 集的写锁获取。
    ///
    /// 仲裁规则（写写串行化从"表级全串行"收紧为"key 交集串行"）：
    /// - 持有者为显式事务且**双方都提供了 key 集**、且**无交集** → 等待者
    ///   **立即并行获取**（快车道命中，两事务同表不同 key 不再排队）；
    /// - 任一方未提供 key（旧调用面 `try_write_for`）/ 有交集 / 持有者是
    ///   自动提交写（语句级原子，无 key 语义）→ 照旧排队（原语义零改动）。
    ///
    /// 正确性：RMW 串行化的残余风险（key 交集判定与实际写入 key 的偏差，
    /// 如快车道判定后语句又写了新 key）由提交时 OCC 校验兜底
    /// （`validate_occ_read_set` first-committer-wins 已有）；锁层只负责
    /// 把无冲突事务的排队消掉。**与隔离级正交**（plan61 P1.1）：快车道只
    /// 影响锁排队粒度，不触碰提交校验强度（RC 跳校验时快车道照常生效——
    /// 并行安全由"写集在各自 workspace 缓冲、互不可见"保证）。
    ///
    /// `keys = None` **或空切片**（调用方拿不到写集/无可提取）等价旧语义
    /// ——全串行，保守正确。空集与任何集 disjoint 恒真：若让空切片直接参与
    /// 仲裁，"写集未知"会被误判为"与谁都无冲突"而错误放行（fastlane 空集
    /// 回归 `empty_key_set_falls_back_to_serialize` 钉死此语义）。
    pub fn try_write_for_keys(
        self: &Arc<Self>,
        txn_id: Option<&str>,
        timeout: Duration,
        keys: Option<&[i64]>,
    ) -> Result<TableWriteGuard, LockTimeout> {
        let key = txn_id.map(|s| s.to_string());
        // 🔴 空切片 = 写集未知（提取失败/无可提取），过滤为 None 走保守排队：
        // 空集 is_disjoint(anything)=true，直接参与仲裁会把"未知"误判为"无冲突"。
        let my_keys: Option<HashSet<i64>> = keys
            .filter(|ks| !ks.is_empty())
            .map(|ks| ks.iter().copied().collect());
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // 写只检查是否有其他写锁持有人（不检查读锁——读写不再互斥）。
            // 🔴 快车道持有者也算现持有者（2026-10-08 旁路洞修复）：主槽释放后
            // 若不把 fastlane_writers 计入占用判定，新写者会经 write_free 通道
            // **绕过快车道持有者的 key 仲裁**直取主槽——快车道持有者的写集被架空
            // （如 T2 fastlane {2} 存活时 T3 无仲裁写 key 2 → 撞键/丢失更新）。
            // 计入后新写者必须走快车道判定（与全部持有者无交集才并行）或排队。
            let write_free = state.txn_writer.is_none()
                && !state.autocommit_writer
                && state.fastlane_writers.is_empty();
            if write_free {
                match &key {
                    Some(id) => {
                        state.txn_writer = Some(id.clone());
                        state.txn_writer_keys = my_keys;
                    }
                    None => state.autocommit_writer = true,
                }
                return Ok(TableWriteGuard {
                    lock: Arc::clone(self),
                    txn_id: key,
                    released: false,
                    fastlane: false,
                });
            }
            // 🔴 快车道判定（plan53 §2.2）：显式事务 vs **全部现持有者**
            // （主持有者 + 既有快车道持有者）——**每一方都提供了 key 集**且与
            // 每一方都无交集 → 并行获取（追加 fastlane 持有者）。任一方无 key
            // 集（None=旧调用面/拿不到写集）/ 有交集 / 自动提交写持锁 → 照旧
            // 排队（保守正确）。
            let fastlane = key.is_some()
                && !state.autocommit_writer
                && my_keys.is_some()
                // 主持有者维度：无主持有者=无冲突（txn_writer_keys=None 同时
                // 表示"主槽空闲"与"主持有者未知写集"，须以 txn_writer 判有无）；
                // 主持有者有登记 → 无交集才放行；未知写集 → 保守排队。
                && match (&state.txn_writer, &state.txn_writer_keys) {
                    (None, _) => true,
                    (Some(_), Some(held)) => my_keys.as_ref().unwrap().is_disjoint(held),
                    (Some(_), None) => false,
                }
                && state.fastlane_writers.values().all(|held_opt| {
                    held_opt
                        .as_ref()
                        .is_some_and(|held| my_keys.as_ref().unwrap().is_disjoint(held))
                });
            if fastlane {
                // 记入快车道持有者（独立集合，与主持有者并行；释放时对称摘除）
                let id = key.clone().unwrap();
                let guard = TableWriteGuard {
                    lock: Arc::clone(self),
                    txn_id: Some(id.clone()),
                    released: false,
                    fastlane: true,
                };
                state.fastlane_writers.insert(id, my_keys);
                drop(state);
                self.cv.notify_all();
                return Ok(guard);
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

    /// plan53 §2.2 收尾（2026-10-08）：同事务多语句 **key 集累积**——已持锁
    /// 事务的后续语句追加新 key 时，与全部**其他**持有者重仲裁后并入登记集。
    ///
    /// 封堵的缺口（v1.3 残余）：每表首条写语句的 key 集曾是该表准入集合，
    /// 后续语句的新 key 经重入短路不仲裁——与快车道持有者撞同 key 时
    /// `ensure_pk_unique` 双双漏检（各自读存储都看不到对方未提交行）→
    /// 重复主键落库。累积后新 key 即刻参与仲裁，且更新后的登记集对后续
    /// 仲裁者可见。
    ///
    /// 语义：
    /// - 空 `new_keys`（提取失败：AUTO_ID/arrow 等未知写集）→ 不扩展直接
    ///   Ok——该语句实际写入键不可预知，残余风险仍由提交时 OCC 校验兜底
    ///   （与 plan53 §2.2 既定兜底口径一致）；
    /// - 我的登记集为 None（未知写集）→ 保守姿态已覆盖一切 key，无需细化；
    /// - 新 key 与任一**其他**持有者交集（对方 None=未知按冲突）→ 等其释放
    ///   后重查，超时 `LockTimeout`（key 级等待不进表级 wait-for 图，互等
    ///   死锁以超时兜底——两扩展会同时超时报错，客户端可重试恢复）；
    /// - 全无交集 → 新 key 并入我的登记集（主槽→`txn_writer_keys`，
    ///   快车道→`fastlane_writers[me]`）。
    pub fn extend_write_keys(
        self: &Arc<Self>,
        txn_id: &str,
        new_keys: &[i64],
        timeout: Duration,
    ) -> Result<(), LockTimeout> {
        if new_keys.is_empty() {
            return Ok(());
        }
        let new_set: HashSet<i64> = new_keys.iter().copied().collect();
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let is_main = state.txn_writer.as_deref() == Some(txn_id);
            let is_fastlane = state.fastlane_writers.contains_key(txn_id);
            if !is_main && !is_fastlane {
                return Ok(()); // 已释放（防御）：无锁可扩
            }
            // 我的登记集为 None=未知写集 → 保守姿态已覆盖新 key，不细化
            let mine_unknown = if is_main {
                state.txn_writer_keys.is_none()
            } else {
                state
                    .fastlane_writers
                    .get(txn_id)
                    .is_some_and(Option::is_none)
            };
            if mine_unknown {
                return Ok(());
            }
            // 与其他持有者重仲裁：对方 None（未知）或与新 key 交集 = 冲突
            let set_conflicts = |held: &Option<HashSet<i64>>| -> bool {
                match held {
                    None => true,
                    Some(h) => !h.is_disjoint(&new_set),
                }
            };
            let main_conflict = !is_main
                && state.txn_writer.is_some()
                && set_conflicts(&state.txn_writer_keys);
            let fastlane_conflict = state
                .fastlane_writers
                .iter()
                .filter(|(id, _)| id.as_str() != txn_id)
                .any(|(_, held)| set_conflicts(held));
            if !main_conflict && !fastlane_conflict {
                if is_main {
                    state
                        .txn_writer_keys
                        .get_or_insert_with(HashSet::new)
                        .extend(new_set);
                } else if let Some(slot) = state.fastlane_writers.get_mut(txn_id) {
                    slot.get_or_insert_with(HashSet::new).extend(new_set);
                }
                return Ok(());
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Err(LockTimeout);
            }
            let (s, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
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

    fn release_write(&self, txn_id: &Option<String>, fastlane: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| {
            tracing::warn!("txn table lock poisoned; recovering (CR-A1)");
            e.into_inner()
        });
        match txn_id {
            Some(id) => {
                if fastlane {
                    // 快车道持有者：摘 fastlane 集合（不动 txn_writer 主持有者）
                    state.fastlane_writers.remove(id);
                } else if state.txn_writer.as_deref() == Some(id.as_str()) {
                    state.txn_writer = None;
                    state.txn_writer_keys = None;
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
    /// plan53 §2.2 快车道持有者标记（release 走 fastlane 摘除分支）
    fastlane: bool,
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
            self.lock.release_write(&self.txn_id, self.fastlane);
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
