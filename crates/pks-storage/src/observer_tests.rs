//! observer.rs 补测：变更分发/拉取/回调注册/取消

mod observer_tests {
    use crate::observer::ObserverSystem;
    use pks_common::change_event::{ChangeEvent, ChangeEventType};

    fn event(table: &str, ts: u64) -> ChangeEvent {
        ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: table.into(),
            id: 1,
            data: std::collections::HashMap::new(),
            timestamp: ts,
        }
    }

    #[test]
    fn dispatch_pull_roundtrip() {
        let reg = ObserverSystem::new();
        reg.dispatch_event(event("t", 1));
        reg.dispatch_event(event("t", 2));
        reg.dispatch_event(event("other", 3));

        // 拉取 t 表：全量
        let events = reg.pull_events("t", 0, 10);
        assert_eq!(events.len(), 2);
        // since 过滤：只要 lsn > 1
        let after1 = reg.pull_events("t", 1, 10);
        assert_eq!(after1.len(), 1, "since=1 应只回 timestamp>1");
        assert_eq!(after1[0].timestamp, 2);
        // limit 截断
        let limited = reg.pull_events("t", 0, 1);
        assert_eq!(limited.len(), 1);
    }

    #[test]
    fn callback_register_and_unregister() {
        let reg = ObserverSystem::new();
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c2 = counter.clone();
        let id = reg.register_observer("t", move |_e| {
            c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        reg.dispatch_event(event("t", 1));
        assert_eq!(
            counter.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "分发应触发回调"
        );
        // 取消后不再触发
        assert!(reg.unregister_observer(id));
        reg.dispatch_event(event("t", 2));
        assert_eq!(
            counter.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "取消后不触发"
        );
        // 重复取消 false
        assert!(!reg.unregister_observer(id));
    }

    /// 表订阅查询：subscription_table 只映射 push 订阅（register_push_subscription）
    #[test]
    fn subscription_table_lookup() {
        let reg = std::sync::Arc::new(ObserverSystem::new());
        let id = reg
            .register_push_subscription("sub_t", None)
            .expect("push 订阅应成功");
        assert_eq!(reg.subscription_table(id), Some("sub_t".to_string()));
        assert_eq!(reg.subscription_table(99999), None);
    }

    /// 时间戳单调
    #[test]
    fn timestamps_monotonic() {
        let reg = ObserverSystem::new();
        let a = reg.next_event_timestamp();
        let b = reg.next_event_timestamp();
        assert!(b > a, "事件时间戳应单调递增");
        assert!(reg.current_timestamp() >= a);
    }
}
