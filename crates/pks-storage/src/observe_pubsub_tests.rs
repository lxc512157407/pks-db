//! observe.rs 补测：pub/sub 订阅模式（ChangeObserver 接收链）

mod observe_pubsub_tests {
    use crate::observe::{ChangeBus, ChangeOp};

    #[test]
    fn subscribe_and_receive() {
        let hub = ChangeBus::new();
        let obs = hub.subscribe();
        assert_eq!(hub.subscriber_count(), 1);

        hub.notify("t", b"k1", ChangeOp::Insert);
        let ev = obs.try_recv().expect("应有事件");
        assert_eq!(ev.table, "t");
        assert_eq!(ev.key, b"k1".to_vec());
        // 再无事件
        assert!(obs.try_recv().is_none());
    }

    /// 表订阅隔离：只收该表事件
    #[test]
    fn table_subscription_filtered() {
        let hub = ChangeBus::new();
        let t1 = hub.subscribe_table("orders");
        hub.notify("orders", b"a", ChangeOp::Insert);
        hub.notify("users", b"b", ChangeOp::Insert);
        let got = t1.drain();
        assert_eq!(got.len(), 1, "只收 orders 表");
        assert_eq!(got[0].key, b"a".to_vec());
    }

    /// lsn 单调推进
    #[test]
    fn lsn_monotonic() {
        let hub = ChangeBus::new();
        let before = hub.current_lsn();
        hub.notify("t", b"k", ChangeOp::Update);
        assert!(hub.current_lsn() > before);
    }

    /// 多订阅者广播
    #[test]
    fn broadcast_to_all() {
        let hub = ChangeBus::new();
        let a = hub.subscribe();
        let b = hub.subscribe();
        assert_eq!(hub.subscriber_count(), 2);
        hub.notify("t", b"k", ChangeOp::Delete);
        assert!(a.try_recv().is_some());
        assert!(b.try_recv().is_some());
    }
}
