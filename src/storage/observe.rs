/// 变更观察层（observe/subscribe）
///
/// 设计：
/// - ChangeEvent：单次数据变更的快照（table, key, op, lsn）
/// - ChangeBus：中央广播总线，管理多个订阅者
/// - ChangeObserver：订阅者句柄，通过 Receiver 接收变更
///
/// 线程安全：ChangeBus 内部用 Mutex 保护订阅者列表，
/// broadcast 时遍历所有 Sender 发送克隆的事件。
/// 订阅者如果已断开（Receiver dropped），自动清理。
use std::sync::{mpsc, Arc, Mutex};

/// 变更操作类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOp {
    Insert,
    Update,
    Delete,
}

/// 单次数据变更事件
#[derive(Debug, Clone)]
pub struct ChangeEvent {
    /// 变更的表名
    pub table: String,
    /// 变更的 key
    pub key: Vec<u8>,
    /// 操作类型
    pub op: ChangeOp,
    /// 单调递增的序列号（LSN）
    pub lsn: u64,
}

/// 变更观察者句柄
pub struct ChangeObserver {
    receiver: mpsc::Receiver<ChangeEvent>,
}

impl ChangeObserver {
    /// 尝试接收一条变更（非阻塞）
    pub fn try_recv(&self) -> Option<ChangeEvent> {
        self.receiver.try_recv().ok()
    }

    /// 阻塞等待一条变更
    pub fn recv(&self) -> Option<ChangeEvent> {
        self.receiver.recv().ok()
    }

    /// 返回迭代器，遍历所有待处理的变更
    pub fn drain(&self) -> Vec<ChangeEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.receiver.try_recv() {
            events.push(event);
        }
        events
    }
}

/// 变更广播总线
pub struct ChangeBus {
    inner: Mutex<ChangeBusInner>,
    /// 全局 LSN 计数器
    lsn: std::sync::atomic::AtomicU64,
}

struct ChangeBusInner {
    /// 所有活跃的订阅者
    subscribers: Vec<mpsc::Sender<ChangeEvent>>,
    /// 可选：按表过滤的订阅者
    /// (table_name, sender)
    table_subscribers: Vec<(String, mpsc::Sender<ChangeEvent>)>,
}

impl ChangeBus {
    /// 创建新的变更总线
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ChangeBusInner {
                subscribers: Vec::new(),
                table_subscribers: Vec::new(),
            }),
            lsn: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// 订阅所有表的变更
    pub fn subscribe(&self) -> ChangeObserver {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut inner) = self.inner.lock() {
            inner.subscribers.push(tx);
        }
        ChangeObserver { receiver: rx }
    }

    /// 订阅指定表的变更
    pub fn subscribe_table(&self, table: &str) -> ChangeObserver {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut inner) = self.inner.lock() {
            inner.table_subscribers.push((table.to_string(), tx));
        }
        ChangeObserver { receiver: rx }
    }

    /// 广播一条变更事件
    pub fn notify(&self, table: &str, key: &[u8], op: ChangeOp) {
        let lsn = self.lsn.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let event = ChangeEvent {
            table: table.to_string(),
            key: key.to_vec(),
            op,
            lsn,
        };

        if let Ok(mut inner) = self.inner.lock() {
            // 广播给全局订阅者，清理已断开的
            inner
                .subscribers
                .retain(|tx| tx.send(event.clone()).is_ok());

            // 广播给表级订阅者
            inner.table_subscribers.retain(|(t, tx)| {
                if t == table {
                    tx.send(event.clone()).is_ok()
                } else {
                    true // 保留非匹配的订阅者
                }
            });
        }
    }

    /// 当前 LSN
    pub fn current_lsn(&self) -> u64 {
        self.lsn.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 活跃订阅者数量
    pub fn subscriber_count(&self) -> usize {
        if let Ok(inner) = self.inner.lock() {
            inner.subscribers.len() + inner.table_subscribers.len()
        } else {
            0
        }
    }
}

impl Default for ChangeBus {
    fn default() -> Self {
        Self {
            inner: Mutex::new(ChangeBusInner {
                subscribers: Vec::new(),
                table_subscribers: Vec::new(),
            }),
            lsn: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_subscribe_and_notify() {
        let bus = ChangeBus::new();
        let observer = bus.subscribe();

        bus.notify("users", b"alice", ChangeOp::Insert);
        bus.notify("users", b"bob", ChangeOp::Insert);

        let events = observer.drain();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].table, "users");
        assert_eq!(events[0].key, b"alice");
        assert_eq!(events[0].op, ChangeOp::Insert);
        assert_eq!(events[0].lsn, 0);
        assert_eq!(events[1].lsn, 1);
    }

    #[test]
    fn test_table_subscribe() {
        let bus = ChangeBus::new();
        let users_obs = bus.subscribe_table("users");
        let orders_obs = bus.subscribe_table("orders");

        bus.notify("users", b"alice", ChangeOp::Insert);
        bus.notify("orders", b"order1", ChangeOp::Insert);
        bus.notify("users", b"bob", ChangeOp::Update);

        let users_events = users_obs.drain();
        let orders_events = orders_obs.drain();

        assert_eq!(users_events.len(), 2);
        assert_eq!(users_events[0].key, b"alice");
        assert_eq!(users_events[1].key, b"bob");

        assert_eq!(orders_events.len(), 1);
        assert_eq!(orders_events[0].key, b"order1");
    }

    #[test]
    fn test_multiple_subscribers() {
        let bus = ChangeBus::new();
        let obs1 = bus.subscribe();
        let obs2 = bus.subscribe();

        bus.notify("test", b"key", ChangeOp::Insert);

        assert_eq!(obs1.drain().len(), 1);
        assert_eq!(obs2.drain().len(), 1);
        assert_eq!(bus.subscriber_count(), 2);
    }

    #[test]
    fn test_subscriber_drop_cleanup() {
        let bus = ChangeBus::new();
        let obs = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 1);

        drop(obs);
        // 下次 notify 时会清理已断开的订阅者
        bus.notify("test", b"key", ChangeOp::Insert);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn test_lsn_monotonic() {
        let bus = ChangeBus::new();
        assert_eq!(bus.current_lsn(), 0);

        bus.notify("t", b"a", ChangeOp::Insert);
        bus.notify("t", b"b", ChangeOp::Update);
        bus.notify("t", b"c", ChangeOp::Delete);

        assert_eq!(bus.current_lsn(), 3);
    }

    #[test]
    fn test_try_recv_nonblocking() {
        let bus = ChangeBus::new();
        let observer = bus.subscribe();

        // 没有事件时 try_recv 返回 None
        assert!(observer.try_recv().is_none());

        bus.notify("t", b"key", ChangeOp::Insert);
        // 有事件时 try_recv 返回 Some
        assert!(observer.try_recv().is_some());
    }
}
