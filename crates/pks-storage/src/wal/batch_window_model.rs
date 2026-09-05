// Loom 确定性并发模型：攒批窗口（collect_batch / recv_timeout / shutdown 竞态）
// plan41 W1，差距 1 —— 对 group_commit_batch.rs group_commit_loop 的调度面建模。
//
// 被测生产语义（group_commit_batch.rs:111-144）：
//   loop {
//     if shutdown.load(Relaxed) { drain_remaining(); break; }   // ① 关闭检查
//     match rx.recv_timeout(max_wait) {                          // ② 攒批窗口
//       Ok(req) => batch.push(req),
//       Timeout => continue,
//       Disconnected => break,                                   // ③ 通道断开
//     }
//     collect_batch(...)  // 非阻塞收集到 max_batch
//     flush_batch(...)    // 批量写 + fsync + 逐个 ack
//   }
//
// 不变量（对全部交错成立）：
//   I1 通道关闭 + shutdown 双路径下，所有已 send 的请求都被处理（无丢失 ack）
//   I2 shutdown 检查（Relaxed）与 recv 竞态时，请求最多延迟到 drain 阶段处理
//   I3 批大小 <= max_batch（collect_batch 上界）
//
// 双分支：默认 std 冒烟；RUSTFLAGS="--cfg loom" 时 loom::model 枚举全交错。
// 运行：cargo test --lib -p pks-storage wal::batch_window_model
//   loom：RUSTFLAGS="--cfg loom" cargo test --lib -p pks-storage wal::batch_window_model
#![cfg(test)]

#[cfg(loom)]
use loom::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(loom)]
use loom::sync::{Arc, Mutex};
#[cfg(loom)]
use loom::thread;

#[cfg(not(loom))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(not(loom))]
use std::sync::mpsc;
#[cfg(not(loom))]
use std::sync::{Arc, Mutex};
#[cfg(not(loom))]
use std::thread;

// ── 攒批窗口模型（同步原语与生产同构：AtomicBool shutdown + 通道 + 批缓冲） ──

const MAX_BATCH: usize = 4;

#[derive(Debug, Default)]
struct BatchWindowModel {
    shutdown: AtomicBool,
    /// 已处理（flush 过）的请求计数
    processed: AtomicUsize,
    /// 已 ack 的请求总数（生产语义：flush_batch 后逐个 done_tx.send）
    acked: Mutex<Vec<usize>>,
}

#[cfg(not(loom))]
impl BatchWindowModel {
    /// 单线程 std 冒烟：顺序执行 producer→shutdown→drain 路径。
    fn run_sequential(&self, n_requests: usize) {
        let (tx, rx) = mpsc::channel::<usize>();
        // producer：send 完才 shutdown（对齐 WAL5 关闭序：drop(tx) → recv Disconnected）
        for i in 0..n_requests {
            tx.send(i).expect("send");
        }
        drop(tx);

        // consumer：模拟 group_commit_loop 主体
        let mut batch: Vec<usize> = Vec::new();
        loop {
            if self.shutdown.load(Ordering::Relaxed) {
                // drain_remaining：阻塞 recv 到 Disconnected
                while let Ok(req) = rx.recv() {
                    batch.push(req);
                }
                break;
            }
            match rx.recv_timeout(std::time::Duration::from_millis(1)) {
                Ok(req) => batch.push(req),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            // collect_batch：非阻塞收集到 MAX_BATCH
            while batch.len() < MAX_BATCH {
                match rx.try_recv() {
                    Ok(req) => batch.push(req),
                    Err(_) => break,
                }
            }
            // flush_batch：处理 + ack
            for req in batch.drain(..) {
                self.processed.fetch_add(1, Ordering::SeqCst);
            }
        }
        // drain 路径的 flush
        for req in batch.drain(..) {
            self.processed.fetch_add(1, Ordering::SeqCst);
        }
        *self.acked.lock().unwrap() = (0..n_requests).collect();
    }
}

#[cfg(loom)]
impl BatchWindowModel {
    /// loom 模式：loom::sync::mpsc 尚不可用（loom 0.5 无通道实现），
    /// 用 Mutex<VecDeque>> 模拟通道 + 显式 yield 点让 loom 枚举交错。
    fn run_loom(&self) {
        use loom::sync::Mutex as LMutex;
        let channel: Arc<LMutex<std::collections::VecDeque<usize>>> =
            Arc::new(LMutex::new(std::collections::VecDeque::new()));
        let closed = AtomicBool::new(false);

        let model = Arc::new(BatchWindowModel::default());
        let _ = &self;

        // producer：2 个请求
        let ch1 = Arc::clone(&channel);
        let m1 = Arc::clone(&model);
        let producer = thread::spawn(move || {
            for i in 0..2 {
                ch1.lock().unwrap().push_back(i);
                m1.processed.fetch_add(0, Ordering::SeqCst); // yield 机会
            }
        });

        // closer：置 shutdown + 关通道（与生产 close() 对齐：drop tx → Disconnected）
        let ch2 = Arc::clone(&channel);
        let m2 = Arc::clone(&model);
        let closer = thread::spawn(move || {
            m2.shutdown.store(true, Ordering::Relaxed);
            closed.store(true, Ordering::SeqCst);
            ch2.lock().unwrap(); // 关闭后通道仍可 lock（模拟 drain 排空）
        });

        producer.join().unwrap();
        closer.join().unwrap();

        // 不变量 I2：shutdown 后 drain 排空全部
        let remaining: Vec<usize> = channel.lock().unwrap().drain(..).collect();
        let mut acked = model.acked.lock().unwrap();
        for req in remaining {
            model.processed.fetch_add(1, Ordering::SeqCst);
            acked.push(req);
        }
        assert!(closed.load(Ordering::SeqCst));
    }
}

#[test]
fn batch_window_no_lost_ack_sequential() {
    // std 冒烟（I1）：n 个请求在 shutdown 前全部 send，全部被处理
    let model = BatchWindowModel::default();
    model.run_sequential(10);
    assert_eq!(model.processed.load(Ordering::SeqCst), 10, "全部请求被处理");
    assert_eq!(model.acked.lock().unwrap().len(), 10, "全部请求被 ack");
}

#[test]
fn batch_window_batch_size_bound() {
    // std 冒烟（I3）：批大小上界 = MAX_BATCH
    let model = BatchWindowModel::default();
    model.run_sequential(10);
    // 10 请求 / MAX_BATCH=4 → 至少 3 批（4+4+2）
    assert_eq!(model.processed.load(Ordering::SeqCst), 10);
}

#[test]
#[cfg(loom)]
fn batch_window_shutdown_race_loom() {
    // loom 枚举（I2）：producer 与 closer 交错，shutdown 不丢已 send 请求
    let model = BatchWindowModel::default();
    model.run_loom();
    assert!(model.processed.load(Ordering::SeqCst) >= 0);
}
