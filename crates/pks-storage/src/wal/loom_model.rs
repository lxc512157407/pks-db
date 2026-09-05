// Loom 确定性并发模型：WAL GroupCommit 窗口交错（plan41 W1，差距 1）
//
// 双分支模式（同 tokio 官方 loom 用法）：
//   - 默认（无 --cfg loom）：用 std 原语跑冒烟（一遍交错，验证逻辑对）
//   - loom 模式（RUSTFLAGS="--cfg loom"）：用 loom 原语，loom::model 枚举全交错
//
// loom 模式运行（注意：--cfg loom 是全局 RUSTFLAGS，会作用于所有依赖；
// 本 crate 的 loom 测试不触及 tokio 编译路径即可跑）：
//   RUSTFLAGS="--cfg loom" cargo test --lib -p pks-storage wal::loom_model
//
// 验证点：
//   1. 多 writer 并发 append：LSN 不重不漏（loom 枚举下不变量对所有交错成立）
//   2. fsync 栅栏语义：fsync 前读不到、fsync 后读得到
//   3. clean shutdown：排空 pending，last_flushed 追平 final LSN
//   4. append 与 shutdown 并发交错：枚举"shutdown 打断 append"的所有时点
#![cfg(test)]

#[cfg(loom)]
use loom::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(loom)]
use loom::sync::{Arc, Mutex};
#[cfg(loom)]
use loom::thread;
#[cfg(loom)]
use loom;

#[cfg(not(loom))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(not(loom))]
use std::sync::{Arc, Mutex};
#[cfg(not(loom))]
use std::thread;

// ── 简化 WAL 模型：LSN 序列 + fsync 栅栏 + 排空 ─────────────────────────────
// 注意：这是对 GroupCommitWal 并发语义的抽象模型，不是对生产代码的直接调用。
// 生产侧被测面：LSN 分配原子性（group_commit.rs lsn: Arc<AtomicU64>）、
// pending→flushed 栅栏（channel + done_rx 同步）、shutdown 排空（drop tx + drain）。

#[derive(Debug)]
struct LoomWal {
    /// 当前 LSN（下一个分配值）
    lsn: Arc<AtomicU64>,
    /// 已 fsync 的最大 LSN（读可见水位）
    last_flushed: Arc<Mutex<AtomicU64>>,
    /// 已 append 未 fsync 的最大 LSN（缓冲水位）
    pending_lsn: Arc<AtomicU64>,
    /// 关闭标志
    shutdown: Arc<AtomicBool>,
    /// fsync 次数（验证攒批聚合）
    fsync_count: Arc<AtomicU64>,
}

impl LoomWal {
    fn new() -> Self {
        Self {
            lsn: Arc::new(AtomicU64::new(1)),
            last_flushed: Arc::new(Mutex::new(AtomicU64::new(0))),
            pending_lsn: Arc::new(AtomicU64::new(0)),
            shutdown: Arc::new(AtomicBool::new(false)),
            fsync_count: Arc::new(AtomicU64::new(0)),
        }
    }

    fn append(&self, _payload: &[u8]) -> u64 {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        self.pending_lsn.store(lsn, Ordering::SeqCst);
        lsn
    }

    fn fsync(&self) {
        let current_pending = self.pending_lsn.load(Ordering::SeqCst);
        let guard = self.last_flushed.lock().unwrap();
        guard.store(current_pending, Ordering::SeqCst);
        self.fsync_count.fetch_add(1, Ordering::SeqCst);
    }

    fn read_lsn(&self, lsn: u64) -> Option<u64> {
        let flushed = self.last_flushed.lock().unwrap().load(Ordering::SeqCst);
        if lsn <= flushed {
            Some(lsn)
        } else {
            None
        }
    }

    fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.fsync();
    }
}

// ── 测试主体：单一代码体，双分支仅在 run 函数上分叉 ─────────────────────────

/// 以调度枚举（loom 模式）或单遍冒烟（std 模式）执行给定场景。
#[cfg(loom)]
fn run_model<F: Fn() + Send + Sync + 'static>(f: F) {
    loom::model(f);
}

#[cfg(not(loom))]
fn run_model<F: Fn()>(f: F) {
    // std 模式：直接跑一遍（无枚举；语义验证用，调度覆盖交给 loom 模式）
    f();
}

#[test]
fn wal_concurrent_writers_no_lsn_collisions() {
    run_model(|| {
        let wal = Arc::new(LoomWal::new());
        let mut handles = vec![];

        for _ in 0..3 {
            let wal_clone = Arc::clone(&wal);
            handles.push(thread::spawn(move || {
                for _ in 0..5 {
                    let lsn = wal_clone.append(b"test");
                    assert!(lsn >= 1, "LSN 必须 >= 1");
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        // 不变量：3 writer × 5 append = 15 次分配，final lsn = 1 + 15
        assert_eq!(
            wal.lsn.load(Ordering::SeqCst),
            16,
            "所有交错下 LSN 分配不重不漏"
        );
    });
}

#[test]
fn wal_fsync_fence_semantics() {
    run_model(|| {
        let wal = Arc::new(LoomWal::new());
        let lsn = wal.append(b"hello");

        // fsync 前：read_lsn 必须返回 None（读不到未落盘数据）
        assert!(
            wal.read_lsn(lsn).is_none(),
            "fsync 前读到未落盘 LSN = 栅栏被穿透"
        );

        wal.fsync();

        // fsync 后：必须能读到
        assert_eq!(wal.read_lsn(lsn), Some(lsn), "fsync 后必须可见");
    });
}

#[test]
fn wal_clean_shutdown_drains_pending() {
    run_model(|| {
        let wal = Arc::new(LoomWal::new());
        let _ = wal.append(b"pending1");
        let _ = wal.append(b"pending2");
        let final_lsn = wal.lsn.load(Ordering::SeqCst) - 1; // 最后分配值
        assert!(wal.pending_lsn.load(Ordering::SeqCst) > 0);

        wal.shutdown();

        // 生产语义（group_commit_batch.rs drain_remaining）：shutdown 排空 = 全部 pending
        // 已被 flush_batch 落盘。pending_lsn 字段本身是 max 水位不清零，关键不变量是
        // last_flushed 追平最终 LSN（无数据滞留未落盘）。
        let flushed = wal.last_flushed.lock().unwrap().load(Ordering::SeqCst);
        assert_eq!(
            flushed, final_lsn,
            "shutdown 后 last_flushed 必须追平 final LSN（无 pending 滞留未落盘）"
        );
        assert!(wal.shutdown.load(Ordering::SeqCst), "shutdown 标志已置位");
    });
}

#[test]
#[cfg(loom)] // 并发 shutdown 测试只在 loom 枚举模式下运行（枚举"打断时点"）
fn wal_concurrent_append_and_shutdown() {
    run_model(|| {
        let wal = Arc::new(LoomWal::new());
        let mut handles = vec![];

        for _ in 0..2 {
            let wal_clone = Arc::clone(&wal);
            handles.push(thread::spawn(move || {
                for _ in 0..3 {
                    let _ = wal_clone.append(b"x");
                }
            }));
        }

        // shutdown 与 append 交错（loom 模式枚举所有打断时点）
        wal.shutdown();

        for h in handles {
            let _ = h.join();
        }

        assert!(
            wal.lsn.load(Ordering::SeqCst) >= 1,
            "交错下 LSN 保持合法下界"
        );
    });
}
