//! BATCH-131：LIST 阻塞弹出的等待/唤醒注册表（BLPOP/BRPOP）。
//!
//! # 设计
//!
//! 每 `(db, key)` 一个 `tokio::sync::Notify`（懒创建，进程级共享——与
//! `MemoryState` 同域：任何连接写列表都能唤醒任何连接上的阻塞者）。
//!
//! - 写侧（push 族成功落库后）调 [`list_notify_one`]：`notify_one()` 在
//!   无等待者时**保留一个 permit**——「先写后等」的竞态（检查空 → 对端写入 →
//!   才开始等）因此不会丢唤醒。
//! - 读侧 [`wait_any`]：对多个 key 并发等 `notified()`（`select_all`），
//!   任一到达即返回；调用方 re-check 列表后继续循环（防虚假唤醒）。
//! - 弹中一个元素后调用方**补发**一次 `notify_one`（链式唤醒），同 key
//!   多条排队 / 队列里还有元素时不必等新 push。
//!
//! # 诚实边界
//!
//! - `Notify` 不保证 FIFO：多等待者时唤醒顺序不严格等于阻塞先后（Redis 是
//!   FIFO 队列）；单等待者/单写者场景语义完全一致。此差异在 README 边界登记。
//! - 锁粒度：注册表 `parking_lot::Mutex` 只在建条目时持有，等待期零锁。

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use tokio::sync::Notify;

type Key = (u8, Vec<u8>);

static NOTIFIERS: OnceLock<Mutex<HashMap<Key, Arc<Notify>>>> = OnceLock::new();

fn table() -> &'static Mutex<HashMap<Key, Arc<Notify>>> {
    NOTIFIERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 取（或建）某 key 的通知器。
fn notifier(db: u8, key: &[u8]) -> Arc<Notify> {
    let mut t = table().lock();
    t.entry((db, key.to_vec()))
        .or_insert_with(|| Arc::new(Notify::new()))
        .clone()
}

/// 写侧通知：某列表 key 有新写入（`notify_one` 保留 permit 防丢唤醒）。
pub(crate) fn list_notify_one(db: u8, key: &[u8]) {
    notifier(db, key).notify_one();
}

/// BATCH-138：流写侧通知——唤醒该 key 的**全部**等待读者（`notify_waiters`
/// 不留 permit）。与 `list_notify_one` 的差别是消费语义：list 弹出即消失，
/// 一个 permit 链式传递即可；stream 读后数据仍在，多个 XREAD BLOCK 读者
/// 都应见到新 entry。虚假唤醒由等待方 re-check 兜底。
pub(crate) fn key_notify_waiters(db: u8, key: &[u8]) {
    notifier(db, key).notify_waiters();
}

/// 读侧等待：任一 key 有新写入时返回。虚假唤醒由调用方 re-check 兜底。
///
/// 实现零新依赖（不引 futures::select_all）：每 key 一个短命监听任务 +
/// `mpsc` 汇合，首个到达即 abort 其余监听（未消费的 `Notify` permit 留在
/// 原处，下次等待仍可见——链式唤醒不丢）。
pub(crate) async fn wait_any(db: u8, keys: &[Vec<u8>]) {
    if keys.is_empty() {
        std::future::pending::<()>().await;
    }
    if keys.len() == 1 {
        notifier(db, &keys[0]).notified().await;
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let mut handles: Vec<tokio::task::JoinHandle<()>> = Vec::with_capacity(keys.len());
    for k in keys {
        let n = notifier(db, k);
        let tx = tx.clone();
        handles.push(tokio::spawn(async move {
            n.notified().await;
            let _ = tx.send(()).await;
        }));
    }
    drop(tx);
    let _ = rx.recv().await;
    for h in handles {
        h.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// permit 语义：先 notify_one 后 await 必须立即返回（不丢唤醒）。
    #[tokio::test]
    async fn notify_before_wait_is_not_lost() {
        let db = 0u8;
        list_notify_one(db, b"early");
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            wait_any(db, &[b"early".to_vec()]),
        )
        .await
        .expect("permit 应让等待立即返回");
    }

    /// 多 key：任一 key 通知即可唤醒。
    #[tokio::test]
    async fn wake_on_any_key() {
        let db = 0u8;
        let keys = vec![b"k1".to_vec(), b"k2".to_vec()];
        let waiter = tokio::spawn(async move { wait_any(db, &keys).await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        list_notify_one(db, b"k2");
        tokio::time::timeout(std::time::Duration::from_millis(500), waiter)
            .await
            .expect("k2 通知应唤醒")
            .unwrap();
    }

    /// 无通知时等待超时（timeout 包裹由调用方）；此测只证不误唤醒。
    #[tokio::test]
    async fn no_notify_times_out() {
        let db = 0u8;
        let r = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            wait_any(db, &[b"quiet".to_vec()]),
        )
        .await;
        assert!(r.is_err(), "无写入不得返回");
    }
}
