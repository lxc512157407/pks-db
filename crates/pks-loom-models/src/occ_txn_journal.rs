//! OCC 事务撤销日志状态机模型（与 crates/pks-bitcask/.../txn_journal_model.rs
//! 同构，本版本跑真 loom 枚举档）。
//!
//! 被测生产语义（pks-bitcask/src/bitcask_backend/txn_journal/mod.rs）：
//! - begin_txn：records.insert + Begin 帧落盘
//! - mark_committed/mark_rolled_back：终态帧落盘 + records.remove
//! - pending_undo()：崩溃恢复读取口（records.values()）
//!
//! 核心不变量（线性一致性）：终态操作返回之后，任何后续 pending_undo()
//! 都必须看不到该事务——移除必须对后续读者立即可见。
//! （这正是 rollback phantom 差距 7 的调度面：终态与读者交错。）

use loom::sync::atomic::AtomicBool;
use loom::sync::{Arc, Mutex};
use loom::thread;
use std::collections::HashMap;

struct JournalModel {
    /// 活跃事务集（生产 records: HashMap<txn_id, TxnRecord> 的模拟）
    active: Arc<Mutex<HashMap<&'static str, u32>>>,
    /// 终态帧已追加标志（WAL 追加序）
    finalized: Arc<AtomicBool>,
}

impl JournalModel {
    fn new() -> Self {
        Self {
            active: Arc::new(Mutex::new(HashMap::from([("t1", 1u32)]))),
            finalized: Arc::new(AtomicBool::new(false)),
        }
    }

    fn commit(&self) {
        // 生产序：append_frame(Commit) → records.remove
        self.finalized.store(true, loom::sync::atomic::Ordering::SeqCst);
        self.active.lock().unwrap().remove("t1");
    }

    fn pending_undo(&self) -> bool {
        self.active.lock().unwrap().contains_key("t1")
    }
}

/// 线性一致性：commit 返回后的任何读取都看不到已终态事务。
#[test]
fn txn_terminal_removal_visible_to_later_readers() {
    loom::model(|| {
        let j = Arc::new(JournalModel::new());

        let jc = Arc::clone(&j);
        let committer = thread::spawn(move || jc.commit());
        committer.join().unwrap(); // commit 完成先于后续读取（线性化点）

        assert!(
            !j.pending_undo(),
            "commit 完成后 pending_undo 仍看到已终态事务 = 移除不可见（rollback phantom 面）"
        );
    });
}

/// 并发交错面：committer 与 reader 同时在飞——任何交错下，
/// reader 看到的要么是终态前快照（true 合法）要么是终态后快照（false 合法），
/// 且一旦观察到 false 便不可再回到 true（单调性：终态不可逆）。
#[test]
fn txn_terminal_is_monotonic() {
    loom::model(|| {
        let j = Arc::new(JournalModel::new());

        let jc = Arc::clone(&j);
        let committer = thread::spawn(move || jc.commit());

        let jr = Arc::clone(&j);
        let reader = thread::spawn(move || jr.pending_undo());

        let saw_pending = reader.join().unwrap();
        committer.join().unwrap();

        // 终态完成后再次读取：必须稳定为 false
        assert!(!j.pending_undo(), "终态后不可回退到 pending");
        // reader 在交错的任何位置读到 true 都合法——不断言 saw_pending；
        // 它的价值在枚举日志：两种交错（先读/后读）都被穷举验证无 panic。
        let _ = saw_pending;
    });
}
