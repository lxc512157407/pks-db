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
use std::sync::{Arc, Mutex, mpsc};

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
    /// #9 FIX: 使用 SyncSender 替代 Sender 实现有界 channel
    subscribers: Vec<mpsc::SyncSender<ChangeEvent>>,
    /// 可选：按表过滤的订阅者
    /// (table_name, sender)
    table_subscribers: Vec<(String, mpsc::SyncSender<ChangeEvent>)>,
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
    ///
    /// #9 FIX: 使用有界 channel（容量 4096）替代无界 channel，防止慢消费者导致 OOM
    pub fn subscribe(&self) -> ChangeObserver {
        let (tx, rx) = mpsc::sync_channel(4096);
        if let Ok(mut inner) = self.inner.lock() {
            inner.subscribers.push(tx);
        }
        ChangeObserver { receiver: rx }
    }

    /// 订阅指定表的变更
    ///
    /// #9 FIX: 使用有界 channel（容量 4096）替代无界 channel，防止慢消费者导致 OOM
    pub fn subscribe_table(&self, table: &str) -> ChangeObserver {
        let (tx, rx) = mpsc::sync_channel(4096);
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
            // BATCH4-🔴-7 修复：原 retain(try_send.is_ok()) 在 channel Full 时
            // 也移除订阅者，导致活但慢的消费者被永久剪枝。
            // 现在仅移除 Disconnected（订阅者真正离开）；Full 时保留订阅者，
            // 本次事件被丢弃但后续事件仍能送达。
            inner
                .subscribers
                .retain(|tx| match tx.try_send(event.clone()) {
                    Ok(()) => true,
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {
                        // channel 满但订阅者仍活着：保留，本次事件丢失
                        tracing::warn!(
                            table = %table,
                            "ChangeBus subscriber channel full, dropping event (lsn={})",
                            lsn
                        );
                        true
                    }
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
                });

            // 广播给表级订阅者（同样区分 Full / Disconnected）
            inner.table_subscribers.retain(|(t, tx)| {
                if t != table {
                    return true;
                }
                match tx.try_send(event.clone()) {
                    Ok(()) => true,
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {
                        tracing::warn!(
                            table = %table,
                            "table-level subscriber channel full, dropping event (lsn={})",
                            lsn
                        );
                        true
                    }
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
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
        match self.inner.lock() {
            Ok(inner) => inner.subscribers.len() + inner.table_subscribers.len(),
            _ => 0,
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
mod change_bus_tests {
    use super::*;

    #[test]
    fn subscribe_and_receive_all_table_events() {
        let bus = ChangeBus::new();
        let obs = bus.subscribe();
        bus.notify("t1", b"k1", ChangeOp::Insert);
        bus.notify("t2", b"k2", ChangeOp::Delete);

        let events = obs.drain();
        assert_eq!(events.len(), 2, "全局订阅者收所有表");
        assert_eq!(events[0].table, "t1");
        assert_eq!(events[0].op, ChangeOp::Insert);
        assert_eq!(events[1].table, "t2");
        assert_eq!(events[1].op, ChangeOp::Delete);
        assert_eq!(events[0].key, b"k1".to_vec());
    }

    #[test]
    fn table_subscriber_only_receives_its_table() {
        let bus = ChangeBus::new();
        let obs_t1 = bus.subscribe_table("t1");
        bus.notify("t1", b"a", ChangeOp::Insert);
        bus.notify("t2", b"b", ChangeOp::Insert);

        let events = obs_t1.drain();
        assert_eq!(events.len(), 1, "表级订阅者只收本表");
        assert_eq!(events[0].table, "t1");
    }

    #[test]
    fn lsn_monotonic_across_notifications() {
        let bus = ChangeBus::new();
        assert_eq!(bus.current_lsn(), 0);
        let obs = bus.subscribe();
        bus.notify("t", b"1", ChangeOp::Insert);
        bus.notify("t", b"2", ChangeOp::Update);
        bus.notify("t", b"3", ChangeOp::Delete);

        let events = obs.drain();
        assert!(events.windows(2).all(|w| w[0].lsn < w[1].lsn), "LSN 单调递增");
        assert_eq!(bus.current_lsn(), 3);
    }

    #[test]
    fn dropped_subscriber_is_cleaned_up() {
        let bus = ChangeBus::new();
        let obs = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 1);
        drop(obs);
        // 下一次 notify 触发 Disconnected 清理
        bus.notify("t", b"k", ChangeOp::Insert);
        assert_eq!(bus.subscriber_count(), 0, "断连订阅者被剪枝");
    }

    #[test]
    fn try_recv_and_drain_semantics() {
        let bus = ChangeBus::new();
        let obs = bus.subscribe();
        assert!(obs.try_recv().is_none(), "无事件时 None");
        bus.notify("t", b"k", ChangeOp::Insert);
        assert!(obs.try_recv().is_some());
        assert!(obs.drain().is_empty(), "取尽后 drain 空");
    }

    #[test]
    fn bounded_channel_slow_consumer_not_pruned() {
        // BATCH4-🔴-7 回归：channel 满时订阅者必须保留（只是丢事件）
        let bus = ChangeBus::new();
        let obs = bus.subscribe();
        // 灌满 4096 容量 + 溢出若干
        for i in 0..4200u64 {
            bus.notify("t", &i.to_le_bytes(), ChangeOp::Update);
        }
        // 慢消费者仍然活着（未被 Full 剪枝）
        assert_eq!(bus.subscriber_count(), 1, "Full 不剪枝");
        // 排干后仍可继续接收
        let n = obs.drain().len();
        assert!(n >= 4096, "至少收到 channel 容量条（实测 {n}）");
        bus.notify("t", b"new", ChangeOp::Insert);
        assert!(obs.try_recv().is_some(), "排干后新事件可达");
    }
}
