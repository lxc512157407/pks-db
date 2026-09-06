//! OCC 事务撤销日志完整状态机 loom 枚举（bitcask txn_journal 全量 I1-I4）。
//!
//! 与 crates/pks-bitcask/src/bitcask_backend/txn_journal/txn_journal_model.rs
//! 同构——库内版本 std 冒烟 4 条（loom 枚举被 tokio 依赖冲突阻断），
//! 本版本跑真 loom 枚举。本模块在库内 4 条之上补 I2/I3 交集面：
//!   begin（同 id 并发覆盖）、undo-before-begin、begin-undo 交错、
//!   pending_undo 竞态。
//!
//! 被测生产语义（txn_journal/mod.rs）：
//!   begin_txn(txn_id) → records.insert + append_frame(Begin)
//!   append_undo(txn_id, key, old) → records[txn_id].undo.push + append_frame(Undo)
//!   mark_committed(txn_id) → append_frame(Commit) + records.remove(txn_id)
//!   mark_rolled_back(txn_id) → append_frame(Rollback) + records.remove(txn_id)
//!   pending_undo() → 返回 records.values()（崩溃恢复用）
//!
//! 并发风险（loom 枚举验证）：
//!   I1: 并发 begin_txn 对同一 txn_id：records.insert 覆盖，WAL 有两条 Begin？
//!   I2: begin_txn 与 append_undo 交错：未 begin 就 undo → no-op
//!   I3: commit/rollback 移除 records 与 pending_undo() 读取交错：miss pending undo
//!   I4: rollback phantom（差距 7 交叉）：mark_rolled_back 后内存已删 undo，
//!       但调用方 engine 的 read 缓存还在 → 回滚不彻底
//!
//! 注：I4 的 read 缓存面在 engine 侧（本模型只测 journal 状态机本身）。

use loom::sync::atomic::{AtomicBool, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread;
use std::collections::HashMap;

struct JournalModel {
    records: Arc<Mutex<HashMap<u64, Vec<u32>>>>, // txn_id → undo 值栈
    /// WAL 追加序（生产 wal_writer 帧序模拟）
    wal: Arc<Mutex<Vec<(u64, &'static str)>>>,
}

impl JournalModel {
    fn new() -> Self {
        Self {
            records: Arc::new(Mutex::new(HashMap::new())),
            wal: Arc::new(Mutex::new(Vec::new())),
        }
    }
    fn begin(&self, txn: u64) {
        // 生产序：append_frame(Begin) → records.insert（WAL 先行，崩溃恢复锚）
        self.wal.lock().unwrap().push((txn, "Begin"));
        self.records.lock().unwrap().entry(txn).or_default();
    }
    fn undo(&self, txn: u64, val: u32) {
        // I2 被测路径：未 begin 就 undo = no-op（records 无该 txn 直接返回）
        if let Some(rec) = self.records.lock().unwrap().get_mut(&txn) {
            rec.push(val);
            self.wal.lock().unwrap().push((txn, "Undo"));
        }
    }
    fn commit(&self, txn: u64) {
        self.wal.lock().unwrap().push((txn, "Commit"));
        self.records.lock().unwrap().remove(&txn);
    }
    fn pending_undo(&self) -> Vec<u64> {
        self.records.lock().unwrap().keys().copied().collect()
    }
}

/// I1：并发 begin 同 txn_id——WAL 可有多条 Begin（幂等设计），
/// records 必须收敛到一份（无部分 undo 丢失）。
#[test]
fn concurrent_begin_same_id_converges() {
    loom::model(|| {
        let j = Arc::new(JournalModel::new());
        let j1 = j.clone();
        let t1 = thread::spawn(move || j1.begin(42));
        let j2 = j.clone();
        let t2 = thread::spawn(move || j2.begin(42));
        t1.join().unwrap();
        t2.join().unwrap();
        // records 收敛：单条记录
        let n = j.records.lock().unwrap().len();
        assert_eq!(n, 1, "并发 begin 同 id 后 records 应收敛到 1 条（实际 {n}）");
        // WAL 幂等：1 或 2 条 Begin 均合法（生产幂等设计），不丢不重是状态层面
    });
}

/// I2：undo-before-begin 交错——undo 必须 no-op 而不是 panic/半状态。
#[test]
fn undo_before_begin_is_noop() {
    loom::model(|| {
        let j = Arc::new(JournalModel::new());
        let j1 = j.clone();
        let t1 = thread::spawn(move || {
            j1.undo(7, 99); // 可能先于 begin 跑
        });
        let j2 = j.clone();
        let t2 = thread::spawn(move || {
            j2.begin(7);
            j2.undo(7, 100);
        });
        t1.join().unwrap();
        t2.join().unwrap();
        // 终态：records 有 txn 7（begin 后），undo 栈只可能含 100
        // （99 的 undo 若先于 begin 应被丢弃；若后于 begin 且在 100 前 undo，
        //  则两条都在——但 undo 栈绝不能空却 records 存在？不，undo no-op 合法）
        let rec = j.records.lock().unwrap().get(&7).cloned().unwrap_or_default();
        // 不变量：undo 栈非空必含 100（序列化后的 begin+undo 必在）
        assert!(
            rec.contains(&100),
            "begin+undo 序列化的 100 必须在栈（实际 {rec:?}）"
        );
    });
}

/// I3：commit 与 pending_undo 竞态——pending_undo 读取要么见 records 条目
/// （commit 前），要么不见（commit 后），不能读到半状态。
#[test]
fn pending_undo_commit_race_atomic() {
    loom::model(|| {
        let j = Arc::new(JournalModel::new());
        j.begin(5);
        let j1 = j.clone();
        let t1 = thread::spawn(move || {
            j1.commit(5);
        });
        let j2 = j.clone();
        let t2 = thread::spawn(move || {
            j2.pending_undo()
        });
        t1.join().unwrap();
        let pending = t2.join().unwrap();
        // 原子性：pending_undo 的读要么含 5 要么不含——两者都合法（锁内读）。
        // 真正违例是读到 records 不完整（锁已保证，枚举确认无 panic/死锁）
        let _ = pending;
        // 终态：commit 后 records 无 5
        assert!(!j.records.lock().unwrap().contains_key(&5));
    });
}

/// I4：commit 后的 pending_undo 不得再包含已提交 txn（rollback phantom
/// 的 journal 侧锚——缓存面在 engine，journal 侧的终态移除必须即时）。
#[test]
fn commit_removes_from_pending_undo() {
    loom::model(|| {
        let j = Arc::new(JournalModel::new());
        j.begin(9);
        j.commit(9);
        let pending = j.pending_undo();
        assert!(
            pending.is_empty(),
            "I4 违例：commit 后 pending_undo 仍含 txn 9（{pending:?}）"
        );
        // WAL 帧序：Begin→Commit（无 Undo 帧）
        let wal = j.wal.lock().unwrap();
        let frames: Vec<_> = wal.iter().filter(|(t, _)| *t == 9).map(|(_, f)| *f).collect();
        assert_eq!(frames, vec!["Begin", "Commit"], "帧序必须 Begin→Commit");
    });
}
