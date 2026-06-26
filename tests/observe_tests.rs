//! ChangeBus 变更广播集成测试（从 src/storage/observe.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - 全局订阅与事件递送顺序
//! - 表级订阅过滤
//! - 多订阅者广播
//! - 订阅者 drop 后自动清理
//! - LSN 单调递增
//! - 非阻塞 try_recv

use pks_db::storage::observe::{ChangeBus, ChangeOp};

/// 全局订阅者应按 notify 顺序收到全部事件，LSN 从 0 单调递增
#[test]
fn observe_subscribe_and_notify_preserves_order() {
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

/// 表级订阅者只收到自己所订阅表的事件
#[test]
fn observe_table_subscribe_filters_by_table() {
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

/// 多个全局订阅者应各自收到同一事件
#[test]
fn observe_multiple_subscribers_each_receive_events() {
    let bus = ChangeBus::new();
    let obs1 = bus.subscribe();
    let obs2 = bus.subscribe();

    bus.notify("test", b"key", ChangeOp::Insert);

    assert_eq!(obs1.drain().len(), 1);
    assert_eq!(obs2.drain().len(), 1);
    assert_eq!(bus.subscriber_count(), 2);
}

/// 订阅者 drop 后，下次 notify 时应被自动清理
#[test]
fn observe_subscriber_drop_cleanup_on_next_notify() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    assert_eq!(bus.subscriber_count(), 1);

    drop(obs);
    // 下次 notify 时会清理已断开的订阅者
    bus.notify("test", b"key", ChangeOp::Insert);
    assert_eq!(bus.subscriber_count(), 0);
}

/// LSN 应随 notify 调用次数单调递增
#[test]
fn observe_lsn_monotonic_with_notify_count() {
    let bus = ChangeBus::new();
    assert_eq!(bus.current_lsn(), 0);

    bus.notify("t", b"a", ChangeOp::Insert);
    bus.notify("t", b"b", ChangeOp::Update);
    bus.notify("t", b"c", ChangeOp::Delete);

    assert_eq!(bus.current_lsn(), 3);
}

/// try_recv 在无事件时返回 None，有事件时返回 Some
#[test]
fn observe_try_recv_is_nonblocking() {
    let bus = ChangeBus::new();
    let observer = bus.subscribe();

    // 没有事件时 try_recv 返回 None
    assert!(observer.try_recv().is_none());

    bus.notify("t", b"key", ChangeOp::Insert);
    // 有事件时 try_recv 返回 Some
    assert!(observer.try_recv().is_some());
}
