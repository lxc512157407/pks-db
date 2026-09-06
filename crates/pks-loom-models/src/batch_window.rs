//! 攒批窗口（collect_batch / shutdown / drain 竞态）loom 枚举模型。
//!
//! 与 crates/pks-storage/src/wal/batch_window_model.rs 同构——库内版本是
//! std 冒烟（loom 枚举被 tokio loom-cfg 依赖冲突阻断，见本 crate Cargo.toml
//! 注释），本版本跑真 loom 枚举（穷举全交错）。
//!
//! 被测生产语义（group_commit_batch.rs group_commit_loop）：
//!   loop {
//!     if shutdown.load(Relaxed) { drain_remaining(); break; }   // ① 关闭检查
//!     match rx.recv_timeout(max_wait) { Ok(req) => batch.push.. } // ② 攒批窗口
//!     collect_batch(...)  // 非阻塞收集到 max_batch
//!     flush_batch(...)    // 批量写 + fsync + 逐个 ack
//!   }
//!
//! 不变量（对全部交错成立）：
//!   I1 通道关闭 + shutdown 双路径下，所有已 send 的请求都被处理（无丢失 ack）
//!   I2 shutdown 检查（Relaxed）与批次处理竞态时，请求最多延迟到 drain 阶段
//!   I3 批大小 <= max_batch（collect_batch 上界）
//!
//! 建模决策（loom 惯用形态，与 wal_group_commit.rs 同款）：
//! - **两阶段**：生产者线程先全部 join（send 的相对顺序被枚举），loop 线程
//!   消费阶段单独枚举——recv 的"阻塞等待"不是被测不变量（通道容量/wakeup
//!   语义属 mpsc 实现），send↔消费的**交错序**才是，两阶段形态完整保留。
//! - Condvar 阻塞等待在 loom 状态机下不可枚举（实测栈溢出——等待点无进展
//!   导致状态爆炸），真实 recv_timeout 的时间边界由"close 后消费至空"建模。

use loom::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread;

struct Chan<T> {
    q: Mutex<std::collections::VecDeque<T>>,
    closed: AtomicBool,
}

impl<T> Chan<T> {
    fn new() -> Self {
        Self {
            q: Mutex::new(std::collections::VecDeque::new()),
            closed: AtomicBool::new(false),
        }
    }
    fn send(&self, v: T) {
        self.q.lock().unwrap().push_back(v);
    }
    fn try_recv(&self) -> Option<T> {
        self.q.lock().unwrap().pop_front()
    }
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

struct LoopModel {
    chan: Arc<Chan<u32>>,
    shutdown: Arc<AtomicBool>,
    /// 已 ack 的请求数（flush 计数——I1 无丢失的观测面）
    acked: Arc<AtomicUsize>,
    /// drain 阶段处理的请求数（I2 延迟处理观测面）
    drained: Arc<AtomicUsize>,
    /// 单批上界（I3）
    max_batch: usize,
    /// 观测到的最大批（I3 断言）
    max_seen_batch: Arc<AtomicUsize>,
}

impl LoopModel {
    /// group_commit_loop 被测骨架：shutdown 检查 → 取一条 → collect → flush。
    /// 两阶段形态：生产者已 join，本循环消费至 Disconnected/shutdown。
    fn run(&self) {
        loop {
            if self.shutdown.load(Ordering::Relaxed) {
                // drain_remaining：排空队列逐个 ack（I2 的兜底路径）
                while let Some(req) = self.chan.try_recv() {
                    self.drained.fetch_add(1, Ordering::SeqCst);
                    self.acked.fetch_add(1, Ordering::SeqCst);
                }
                break;
            }
            match self.chan.try_recv() {
                Some(req) => {
                    let mut batch = vec![req];
                    // collect_batch：非阻塞收集到 max_batch（I3 上界）
                    while batch.len() < self.max_batch {
                        match self.chan.try_recv() {
                            Some(r) => batch.push(r),
                            None => break,
                        }
                    }
                    self.max_seen_batch
                        .fetch_max(batch.len(), Ordering::SeqCst);
                    // flush_batch：批量写 + 逐个 ack
                    for _ in batch {
                        self.acked.fetch_add(1, Ordering::SeqCst);
                    }
                }
                None => {
                    // 队列空：真实代码 recv_timeout 等待窗口；两阶段下生产者
                    // 已全部 join 且 close 在前——空即 Disconnected 语义。
                    break;
                }
            }
        }
    }
}

/// I1 + I2 + I3：双生产者交错 send（顺序被枚举）→ loop 消费 + shutdown
/// drain 兜底 → 全部 ack 无丢失、批有界、drain 不重复。
#[test]
fn batch_no_loss_and_bounded() {
    loom::model(|| {
        let model = Arc::new(LoopModel {
            chan: Arc::new(Chan::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
            acked: Arc::new(AtomicUsize::new(0)),
            drained: Arc::new(AtomicUsize::new(0)),
            max_batch: 4,
            max_seen_batch: Arc::new(AtomicUsize::new(0)),
        });

        // 阶段一：生产者交错 send（loom 枚举两线程的全部相对顺序）
        let m1 = model.clone();
        let p1 = thread::spawn(move || {
            m1.chan.send(1);
            m1.chan.send(2);
        });
        let m2 = model.clone();
        let p2 = thread::spawn(move || {
            m2.chan.send(3);
        });
        p1.join().unwrap();
        p2.join().unwrap();

        // 阶段二：close → loop 消费（shutdown 的置位与消费交错被枚举）
        model.chan.close();
        let m3 = model.clone();
        let consumer = thread::spawn(move || {
            m3.run();
        });
        // shutdown 与消费交错：loom 枚举 store 在 loop 任一步之间切入
        model.shutdown.store(true, Ordering::SeqCst);
        consumer.join().unwrap();

        let acked = model.acked.load(Ordering::SeqCst);
        assert_eq!(
            acked, 3,
            "I1 违例：3 条已 send 请求 ack={acked}（丢 {}）",
            3i64 - acked as i64
        );
        let drained = model.drained.load(Ordering::SeqCst);
        assert!(
            drained <= 3,
            "I2：drain 处理 {drained} 条（<=3，超出=重复 ack）"
        );
        let seen = model.max_seen_batch.load(Ordering::SeqCst);
        assert!(seen <= 4, "I3 违例：批大小 {seen} > max_batch=4");
    });
}

/// I3 收紧：max_batch=2 下 5 条请求——批被截断，全部 ack。
#[test]
fn batch_respects_tight_max_batch() {
    loom::model(|| {
        let model = Arc::new(LoopModel {
            chan: Arc::new(Chan::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
            acked: Arc::new(AtomicUsize::new(0)),
            drained: Arc::new(AtomicUsize::new(0)),
            max_batch: 2,
            max_seen_batch: Arc::new(AtomicUsize::new(0)),
        });
        let m1 = model.clone();
        let p1 = thread::spawn(move || {
            for i in 0..5u32 {
                m1.chan.send(i);
            }
        });
        p1.join().unwrap();
        model.chan.close();
        let m2 = model.clone();
        let consumer = thread::spawn(move || {
            m2.run();
        });
        model.shutdown.store(true, Ordering::SeqCst);
        consumer.join().unwrap();

        assert_eq!(model.acked.load(Ordering::SeqCst), 5, "I1：5 条全部 ack");
        let seen = model.max_seen_batch.load(Ordering::SeqCst);
        assert!(seen <= 2, "I3 违例：批 {seen} > max_batch=2");
    });
}
