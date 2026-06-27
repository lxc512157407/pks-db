//! storage/observer.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/observer.rs（239 行）。
//! 覆盖 ObserverSystem：推送（回调）+ 拉取（轮询）双模式事件系统。
//!
//! 覆盖分支：
//! - **new / Default**：构造
//! - **register_observer / register_filtered_observer**：注册回调（无/有过滤）
//! - **unregister_observer**：命中 / 未命中
//! - **dispatch_event**：缓冲 or_default / 超 10000 裁剪 / 表匹配回调 / 过滤匹配 / 无过滤全收
//! - **pull_events**：表存在(时间戳过滤+limit) / 表缺失 → 空
//! - **current_timestamp**：序列号
//! - **register_push_subscription**：有/无过滤 / 队列上限 1000
//! - **drain_push_events**：存在(取出清空) / 不存在 → 空
//! - **has_push_events**：存在 → len / 不存在 → 0
//! - **cleanup_push_subscription**：存在(移除 observer+queue) / 不存在 → 无操作
//! - **prune_events**：超 keep_last 裁剪 / 未超 → 无操作
//! - **event_matches_filters**：全匹配 / 部分不匹配 / key 缺失

use pks_db::protocol::{ChangeEvent, ChangeEventType};
use pks_db::storage::observer::ObserverSystem;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

// ====================================================================
// 辅助
// ====================================================================

fn make_event(table: &str, id: i64, timestamp: u64) -> ChangeEvent {
    ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: table.into(),
        id,
        data: HashMap::new(),
        timestamp,
    }
}

fn make_event_with_data(table: &str, id: i64, timestamp: u64, key: &str, val: &str) -> ChangeEvent {
    let mut data = HashMap::new();
    data.insert(key.into(), val.into());
    ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: table.into(),
        id,
        data,
        timestamp,
    }
}

// ====================================================================
// new / Default
// ====================================================================

/// new() 创建空系统，current_timestamp >= 1（EVENT_SEQ 初始 1）。
#[test]
fn observer_system_new_initial_state() {
    let sys = ObserverSystem::new();
    assert!(sys.current_timestamp() >= 1, "EVENT_SEQ 初始为 1");
}

/// Default 等价于 new。
#[test]
fn observer_system_default() {
    let sys = ObserverSystem::default();
    assert!(sys.current_timestamp() >= 1);
}

// ====================================================================
// register_observer / unregister_observer
// ====================================================================

/// register_observer 返回递增 ID。
#[test]
fn register_observer_returns_incrementing_id() {
    let sys = ObserverSystem::new();
    let id1 = sys.register_observer("users", |_| {});
    let id2 = sys.register_observer("orders", |_| {});
    assert!(id2 > id1, "ID 应递增");
}

/// unregister_observer：命中 → true。
#[test]
fn unregister_observer_hit_returns_true() {
    let sys = ObserverSystem::new();
    let id = sys.register_observer("users", |_| {});
    assert!(sys.unregister_observer(id), "存在的 ID 应返回 true");
}

/// unregister_observer：未命中 → false。
#[test]
fn unregister_observer_miss_returns_false() {
    let sys = ObserverSystem::new();
    assert!(!sys.unregister_observer(99999), "不存在的 ID 应返回 false");
}

// ====================================================================
// dispatch_event：回调触发与表过滤
// ====================================================================

/// dispatch_event 触发匹配表的回调。
#[test]
fn dispatch_event_triggers_matching_callback() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    sys.register_observer("users", move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    sys.dispatch_event(make_event("users", 1, 100));
    assert_eq!(counter.load(Ordering::Relaxed), 1, "回调应被触发 1 次");
}

/// dispatch_event 不触发不匹配表的回调。
#[test]
fn dispatch_event_skips_non_matching_table() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    sys.register_observer("users", move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    sys.dispatch_event(make_event("orders", 1, 100));
    assert_eq!(counter.load(Ordering::Relaxed), 0, "不匹配表不应触发");
}

/// dispatch_event 无过滤观察者收到所有匹配表事件。
#[test]
fn dispatch_event_no_filter_receives_all() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    sys.register_observer("users", move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    sys.dispatch_event(make_event("users", 1, 100));
    sys.dispatch_event(make_event("users", 2, 101));
    sys.dispatch_event(make_event("users", 3, 102));
    assert_eq!(counter.load(Ordering::Relaxed), 3);
}

// ====================================================================
// dispatch_event：过滤观察者
// ====================================================================

/// 带过滤条件的观察者：data 匹配时触发。
#[test]
fn dispatch_event_filtered_observer_match() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    let mut filters = HashMap::new();
    filters.insert("status".into(), "active".into());
    sys.register_filtered_observer("users", filters, move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    // 匹配过滤
    sys.dispatch_event(make_event_with_data("users", 1, 100, "status", "active"));
    assert_eq!(counter.load(Ordering::Relaxed), 1);
}

/// 带过滤条件的观察者：data 不匹配时不触发。
#[test]
fn dispatch_event_filtered_observer_no_match() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    let mut filters = HashMap::new();
    filters.insert("status".into(), "active".into());
    sys.register_filtered_observer("users", filters, move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    // 不匹配过滤
    sys.dispatch_event(make_event_with_data("users", 1, 100, "status", "inactive"));
    assert_eq!(counter.load(Ordering::Relaxed), 0, "不匹配过滤不应触发");
}

/// 带过滤条件的观察者：data 缺少 key 时不触发。
#[test]
fn dispatch_event_filtered_observer_missing_key() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    let mut filters = HashMap::new();
    filters.insert("status".into(), "active".into());
    sys.register_filtered_observer("users", filters, move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    // data 中没有 "status" key
    sys.dispatch_event(make_event("users", 1, 100));
    assert_eq!(counter.load(Ordering::Relaxed), 0, "key 缺失不应触发");
}

// ====================================================================
// dispatch_event：缓冲区裁剪（>10000）
// ====================================================================

/// 缓冲区超过 10000 条时自动裁剪，仅保留最近 10000 条。
#[test]
fn dispatch_event_trims_buffer_over_10000() {
    let sys = ObserverSystem::new();
    for i in 0..10001i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    // pull_events 取全部（limit 足够大），应只有 10000 条
    let events = sys.pull_events("users", 0, 20000);
    assert_eq!(events.len(), 10000, "应裁剪到 10000 条");
    // 最早的事件(id=0)应被丢弃，最晚的(id=10000)应保留
    assert_eq!(events[0].id, 1, "最早的 id=0 应被裁剪");
    assert_eq!(events.last().unwrap().id, 10000);
}

// ====================================================================
// pull_events
// ====================================================================

/// pull_events：按时间戳过滤 + limit 截断。
#[test]
fn pull_events_filters_by_timestamp_and_limit() {
    let sys = ObserverSystem::new();
    for i in 0..10i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    // since=5 → 只返回 timestamp > 5 的（即 6,7,8,9）
    let events = sys.pull_events("users", 5, 100);
    assert_eq!(events.len(), 4);
    // limit=2
    let limited = sys.pull_events("users", 0, 2);
    assert_eq!(limited.len(), 2);
}

/// pull_events：表不存在 → 空 Vec。
#[test]
fn pull_events_missing_table_returns_empty() {
    let sys = ObserverSystem::new();
    let events = sys.pull_events("nonexistent", 0, 100);
    assert!(events.is_empty());
}

// ====================================================================
// register_push_subscription / drain_push_events / has_push_events
// ====================================================================

/// register_push_subscription（无过滤）+ dispatch → 队列累积。
#[test]
fn push_subscription_no_filter_accumulates() {
    let sys = Arc::new(ObserverSystem::new());
    let sub_id = sys
        .register_push_subscription("users", None)
        .expect("注册失败");
    sys.dispatch_event(make_event("users", 1, 100));
    sys.dispatch_event(make_event("users", 2, 101));
    assert_eq!(sys.has_push_events(sub_id), 2, "应有 2 条待推送");
    let drained = sys.drain_push_events(sub_id);
    assert_eq!(drained.len(), 2);
    assert_eq!(sys.has_push_events(sub_id), 0, "drain 后应清空");
}

/// register_push_subscription（有过滤）：仅匹配事件入队。
#[test]
fn push_subscription_with_filter_filters() {
    let sys = Arc::new(ObserverSystem::new());
    let mut filters = HashMap::new();
    filters.insert("status".into(), "active".into());
    let sub_id = sys
        .register_push_subscription("users", Some(filters))
        .expect("注册失败");
    sys.dispatch_event(make_event_with_data("users", 1, 100, "status", "active"));
    sys.dispatch_event(make_event_with_data("users", 2, 101, "status", "inactive"));
    assert_eq!(sys.has_push_events(sub_id), 1, "只有匹配过滤的事件入队");
}

/// push 队列上限 1000：超过后丢弃。
#[test]
fn push_queue_caps_at_1000() {
    let sys = Arc::new(ObserverSystem::new());
    let sub_id = sys
        .register_push_subscription("users", None)
        .expect("注册失败");
    for i in 0..1005i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    assert_eq!(sys.has_push_events(sub_id), 1000, "队列应上限 1000");
}

/// drain_push_events：不存在的 subscription_id → 空 Vec。
#[test]
fn drain_push_events_missing_returns_empty() {
    let sys = Arc::new(ObserverSystem::new());
    let drained = sys.drain_push_events(99999);
    assert!(drained.is_empty());
}

/// has_push_events：不存在的 subscription_id → 0。
#[test]
fn has_push_events_missing_returns_zero() {
    let sys = Arc::new(ObserverSystem::new());
    assert_eq!(sys.has_push_events(99999), 0);
}

// ====================================================================
// cleanup_push_subscription
// ====================================================================

/// cleanup_push_subscription：存在的订阅 → 移除 observer + queue。
#[test]
fn cleanup_push_subscription_removes_observer_and_queue() {
    let sys = Arc::new(ObserverSystem::new());
    let sub_id = sys
        .register_push_subscription("users", None)
        .expect("注册失败");
    sys.dispatch_event(make_event("users", 1, 100));
    assert_eq!(sys.has_push_events(sub_id), 1);
    sys.cleanup_push_subscription(sub_id);
    assert_eq!(sys.has_push_events(sub_id), 0, "cleanup 后队列应移除");
    // observer 也应被移除：再 dispatch 不应入队
    sys.dispatch_event(make_event("users", 2, 101));
    assert_eq!(sys.has_push_events(sub_id), 0, "observer 移除后不再入队");
}

/// cleanup_push_subscription：不存在的订阅 → 无操作（不 panic）。
#[test]
fn cleanup_push_subscription_missing_no_op() {
    let sys = Arc::new(ObserverSystem::new());
    sys.cleanup_push_subscription(99999); // 不应 panic
}

// ====================================================================
// prune_events
// ====================================================================

/// prune_events：len > keep_last → 裁剪到 keep_last。
#[test]
fn prune_events_trims_to_keep_last() {
    let sys = ObserverSystem::new();
    for i in 0..10i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    sys.prune_events("users", 3);
    let events = sys.pull_events("users", 0, 100);
    assert_eq!(events.len(), 3, "应裁剪到 3 条");
    assert_eq!(events[0].id, 7, "保留最后 3 条");
}

/// prune_events：len <= keep_last → 无操作。
#[test]
fn prune_events_no_op_when_within_keep() {
    let sys = ObserverSystem::new();
    for i in 0..3i64 {
        // timestamp 从 1 开始，避免 pull_events(since=0) 的 > 过滤排除 timestamp=0
        sys.dispatch_event(make_event("users", i, (i + 1) as u64));
    }
    sys.prune_events("users", 10);
    let events = sys.pull_events("users", 0, 100);
    assert_eq!(events.len(), 3, "未超 keep_last 不应裁剪");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：dispatch N 条后 pull_events(since=0, limit>=N) 返回 N 条（N <= 10000）。
    #[test]
    fn pull_count_matches_dispatch_count(n in 0u32..500) {
        let sys = ObserverSystem::new();
        for i in 0..n {
            // timestamp 从 1 开始，避免 pull_events(since=0) 的 > 过滤排除 timestamp=0
            sys.dispatch_event(make_event("t", i as i64, (i + 1) as u64));
        }
        let events = sys.pull_events("t", 0, 10000);
        prop_assert_eq!(events.len(), n as usize);
    }

    /// 不变量：register 后立即 unregister，再 dispatch 不触发回调。
    #[test]
    fn unregister_prevents_callback(n in 1u32..10) {
        let sys = ObserverSystem::new();
        let counter = Arc::new(AtomicU64::new(0));
        let c = Arc::clone(&counter);
        let oid = sys.register_observer("t", move |_| {
            c.fetch_add(1, Ordering::Relaxed);
        });
        sys.unregister_observer(oid);
        for _ in 0..n {
            sys.dispatch_event(make_event("t", 1, 100));
        }
        prop_assert_eq!(counter.load(Ordering::Relaxed), 0);
    }
}
