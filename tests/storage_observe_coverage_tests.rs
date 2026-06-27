//! storage/observe.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/observe.rs（161 行）。
//! 覆盖变更观察层：ChangeBus 广播总线 + ChangeObserver 订阅句柄。
//!
//! 覆盖分支：
//! - **ChangeBus::new / Default**：两种构造方式
//! - **subscribe / subscribe_table**：全表订阅 / 表级订阅
//! - **notify**：LSN 递增 / 全表广播 / 表级过滤（匹配发送 / 非匹配保留）/ 慢消费者自动剔除
//! - **current_lsn**：递增计数
//! - **subscriber_count**：活跃数（全表+表级）
//! - **ChangeObserver::try_recv**：有事件 / 无事件
//! - **ChangeObserver::recv**：阻塞收到 / 断开返回 None
//! - **ChangeObserver::drain**：批量排空 / 空

use pks_db::storage::observe::{ChangeBus, ChangeOp};
use std::sync::Arc;

// ====================================================================
// ChangeBus 构造：new / Default
// ====================================================================

/// new() 返回 Arc<ChangeBus>，初始 LSN=0，无订阅者。
#[test]
fn change_bus_new_initial_state() {
    let bus = ChangeBus::new();
    assert_eq!(bus.current_lsn(), 0, "初始 LSN 应为 0");
    assert_eq!(bus.subscriber_count(), 0, "初始无订阅者");
    assert!(Arc::strong_count(&bus) >= 1, "new 返回 Arc");
}

/// Default 等价于空总线（注意 Default 返回 Self，不是 Arc）。
#[test]
fn change_bus_default() {
    let bus = ChangeBus::default();
    assert_eq!(bus.current_lsn(), 0);
    assert_eq!(bus.subscriber_count(), 0);
}

// ====================================================================
// subscribe / subscribe_table
// ====================================================================

/// subscribe() 增加一个全表订阅者。
#[test]
fn subscribe_adds_global_subscriber() {
    let bus = ChangeBus::new();
    let _obs = bus.subscribe();
    assert_eq!(bus.subscriber_count(), 1, "subscribe 后应有 1 个订阅者");
}

/// subscribe_table() 增加一个表级订阅者。
#[test]
fn subscribe_table_adds_table_subscriber() {
    let bus = ChangeBus::new();
    let _obs = bus.subscribe_table("users");
    assert_eq!(bus.subscriber_count(), 1);
}

/// 混合订阅：全表 + 表级。
#[test]
fn mixed_subscribe_counts_both() {
    let bus = ChangeBus::new();
    let _g = bus.subscribe();
    let _t1 = bus.subscribe_table("users");
    let _t2 = bus.subscribe_table("orders");
    assert_eq!(bus.subscriber_count(), 3, "1 全表 + 2 表级 = 3");
}

// ====================================================================
// notify：LSN 递增与全表广播
// ====================================================================

/// notify 后 LSN 单调递增。
#[test]
fn notify_increments_lsn() {
    let bus = ChangeBus::new();
    bus.notify("t", b"k1", ChangeOp::Insert);
    assert_eq!(bus.current_lsn(), 1);
    bus.notify("t", b"k2", ChangeOp::Update);
    assert_eq!(bus.current_lsn(), 2);
    bus.notify("t", b"k3", ChangeOp::Delete);
    assert_eq!(bus.current_lsn(), 3);
}

/// 全表订阅者收到所有表的变更。
#[test]
fn global_subscriber_receives_all_tables() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    bus.notify("users", b"u1", ChangeOp::Insert);
    bus.notify("orders", b"o1", ChangeOp::Delete);

    let e1 = obs.try_recv().expect("应收到第一条");
    assert_eq!(e1.table, "users");
    assert_eq!(e1.key, b"u1");
    assert_eq!(e1.op, ChangeOp::Insert);
    assert_eq!(e1.lsn, 0);

    let e2 = obs.try_recv().expect("应收到第二条");
    assert_eq!(e2.table, "orders");
    assert_eq!(e2.op, ChangeOp::Delete);
    assert_eq!(e2.lsn, 1);
}

// ====================================================================
// notify：表级过滤
// ====================================================================

/// 表级订阅者只收到匹配表的变更。
#[test]
fn table_subscriber_receives_only_matching_table() {
    let bus = ChangeBus::new();
    let users_obs = bus.subscribe_table("users");
    bus.notify("users", b"u1", ChangeOp::Insert);
    bus.notify("orders", b"o1", ChangeOp::Insert);

    let e = users_obs.try_recv().expect("应收到 users 变更");
    assert_eq!(e.table, "users");
    // orders 变更不应送达 users 订阅者
    assert!(users_obs.try_recv().is_none(), "不应收到 orders 变更");
}

/// 非匹配表的订阅者在广播后仍保留。
#[test]
fn non_matching_table_subscriber_retained() {
    let bus = ChangeBus::new();
    let _users_obs = bus.subscribe_table("users");
    // 广播 orders 变更：users 订阅者不匹配但应保留
    bus.notify("orders", b"o1", ChangeOp::Insert);
    assert_eq!(bus.subscriber_count(), 1, "非匹配表订阅者应保留");
}

// ====================================================================
// ChangeObserver::try_recv / recv / drain
// ====================================================================

/// try_recv：无事件时返回 None。
#[test]
fn try_recv_empty_returns_none() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    assert!(obs.try_recv().is_none(), "无事件时应返回 None");
}

/// try_recv：有事件时返回 Some。
#[test]
fn try_recv_with_event_returns_some() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    bus.notify("t", b"k", ChangeOp::Insert);
    assert!(obs.try_recv().is_some());
}

/// recv：阻塞收到事件。
#[test]
fn recv_blocks_until_event() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    bus.notify("t", b"k", ChangeOp::Update);
    let e = obs.recv().expect("应阻塞收到事件");
    assert_eq!(e.op, ChangeOp::Update);
}

/// recv：所有发送者断开后返回 None。
#[test]
fn recv_returns_none_when_disconnected() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    drop(bus);
    // bus drop 后，observer 的 sender 端全部释放，channel 断开
    assert!(obs.recv().is_none(), "断开后 recv 应返回 None");
}

/// drain：批量排空所有待处理事件。
#[test]
fn drain_collects_all_pending() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    bus.notify("t", b"1", ChangeOp::Insert);
    bus.notify("t", b"2", ChangeOp::Insert);
    bus.notify("t", b"3", ChangeOp::Insert);
    let events = obs.drain();
    assert_eq!(events.len(), 3, "应排空 3 条事件");
    assert!(obs.drain().is_empty(), "再次 drain 应为空");
}

/// drain：无事件时返回空 Vec。
#[test]
fn drain_empty_returns_empty_vec() {
    let bus = ChangeBus::new();
    let obs = bus.subscribe();
    assert!(obs.drain().is_empty());
}

// ====================================================================
// notify：慢消费者自动剔除（有界 channel 满 → try_send 失败 → retain 移除）
// ====================================================================

/// 慢消费者：channel 满（4096）后下一次 notify 的 try_send 失败，订阅者被剔除。
#[test]
fn slow_consumer_is_evicted_when_channel_full() {
    let bus = ChangeBus::new();
    let _obs = bus.subscribe(); // 不 drain，填满 channel
    assert_eq!(bus.subscriber_count(), 1);
    // 填满 4096 容量
    for i in 0..4096u32 {
        bus.notify("t", &i.to_be_bytes(), ChangeOp::Insert);
    }
    assert_eq!(bus.subscriber_count(), 1, "channel 满之前订阅者应仍在");
    // 第 4097 条：try_send 失败 → retain 移除该订阅者
    bus.notify("t", b"overflow", ChangeOp::Insert);
    assert_eq!(bus.subscriber_count(), 0, "慢消费者应被剔除");
}

/// 慢表级消费者：匹配表满后被剔除，非匹配表保留。
#[test]
fn slow_table_consumer_evicted_matching_only() {
    let bus = ChangeBus::new();
    let _users_obs = bus.subscribe_table("users");
    let _orders_obs = bus.subscribe_table("orders");
    // 填满 users 订阅者（orders 不匹配不收）
    for i in 0..4096u32 {
        bus.notify("users", &i.to_be_bytes(), ChangeOp::Insert);
    }
    assert_eq!(bus.subscriber_count(), 2, "两个订阅者都应在");
    // users 满了，下一次 users notify 剔除 users 订阅者
    bus.notify("users", b"x", ChangeOp::Insert);
    assert_eq!(
        bus.subscriber_count(),
        1,
        "users 慢消费者被剔除，orders 保留"
    );
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：notify N 次后 current_lsn == N。
    #[test]
    fn lsn_equals_notify_count(n in 0u32..200) {
        let bus = ChangeBus::new();
        for _ in 0..n {
            bus.notify("t", b"k", ChangeOp::Insert);
        }
        prop_assert_eq!(bus.current_lsn(), n as u64);
    }

    /// 不变量：单个订阅者 drain 的事件数 == notify 次数（未溢出时）。
    #[test]
    fn drain_count_equals_notify_count(n in 0u32..1000) {
        let bus = ChangeBus::new();
        let obs = bus.subscribe();
        for _ in 0..n {
            bus.notify("t", b"k", ChangeOp::Insert);
        }
        let drained = obs.drain();
        prop_assert_eq!(drained.len(), n as usize);
    }
}
