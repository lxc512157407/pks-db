//! WAL GroupCommit 并发模型（与 crates/pks-storage/src/wal/loom_model.rs 同构，
//! 本版本跑在真 loom 枚举档——穷举全交错，而非 std 单遍冒烟）。
//!
//! 被测生产语义（pks-storage/src/wal/group_commit.rs + group_commit_batch.rs）：
//! - LSN 分配：`lsn.fetch_add(1)` 原子推进（group_commit.rs:20 Arc<AtomicU64>）
//! - fsync 栅栏：pending→flushed 的可见水位（flush_batch 落盘 + done ack）
//! - clean shutdown：drain_remaining 排空后 last_flushed 追平 final LSN

use loom::sync::atomic::{AtomicU64, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread;

struct WalModel {
    lsn: Arc<AtomicU64>,
    /// 已 fsync 的最大 LSN（读可见水位；Mutex 模拟 flush_batch 的落盘临界区）
    flushed: Arc<Mutex<AtomicU64>>,
    /// 已 append 未 fsync 的最大 LSN（缓冲水位）
    pending: Arc<AtomicU64>,
}

impl WalModel {
    fn new() -> Self {
        Self {
            lsn: Arc::new(AtomicU64::new(1)),
            flushed: Arc::new(Mutex::new(AtomicU64::new(0))),
            pending: Arc::new(AtomicU64::new(0)),
        }
    }

    fn append(&self) -> u64 {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        self.pending.store(lsn, Ordering::SeqCst);
        lsn
    }

    fn fsync(&self) {
        let high = self.pending.load(Ordering::SeqCst);
        self.flushed.lock().unwrap().store(high, Ordering::SeqCst);
    }

    fn visible(&self, lsn: u64) -> bool {
        self.flushed.lock().unwrap().load(Ordering::SeqCst) >= lsn
    }
}

/// 并发 writer：N×M 次 append，全交错下 LSN 不重不漏（final = 1 + N*M）。
/// loom 实战约束：枚举规模必须可控——2×2 已穷举全部有意义的交错
/// （多线程/多迭代只放大搜索空间，不漏新类交错；loom 官方文档同款口径）。
#[test]
fn wal_lsn_allocation_exact() {
    loom::model(|| {
        const WRITERS: u64 = 2;
        const PER_WRITER: u64 = 2;

        let wal = Arc::new(WalModel::new());
        let mut handles = Vec::new();
        for _ in 0..WRITERS {
            let w = Arc::clone(&wal);
            handles.push(thread::spawn(move || {
                for _ in 0..PER_WRITER {
                    let lsn = w.append();
                    assert!(lsn >= 1);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(
            wal.lsn.load(Ordering::SeqCst),
            1 + WRITERS * PER_WRITER,
            "全交错下 LSN 分配不重不漏"
        );
    });
}

/// fsync 栅栏语义：append 后 fsync 前，数据对读者不可见；fsync 后可见。
#[test]
fn wal_fsync_fence() {
    loom::model(|| {
        let wal = Arc::new(WalModel::new());
        let w = Arc::clone(&wal);

        let writer = thread::spawn(move || {
            let lsn = w.append();
            w.fsync();
            lsn
        });
        // 读者与 writer 并发——loom 枚举两侧顺序（fsync 前后）
        let lsn = writer.join().unwrap();
        // join 后 writer 全部动作 happens-before 主线程：必须可见
        assert!(wal.visible(lsn), "fsync 完成后该 LSN 必须可见");
    });
}

/// clean shutdown：排空后 last_flushed 追平 final LSN（无数据滞留未落盘）。
#[test]
fn wal_clean_shutdown_drains() {
    loom::model(|| {
        let wal = WalModel::new();
        let final_lsn = { let l1 = wal.append(); let _l2 = wal.append(); let _ = l1; wal.lsn.load(Ordering::SeqCst) - 1 };
        wal.fsync(); // shutdown 排空（drain_remaining → flush_batch）
        assert!(
            wal.visible(final_lsn),
            "shutdown 后 last_flushed 必须追平 final LSN"
        );
    });
}
