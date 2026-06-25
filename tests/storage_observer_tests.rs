//! Storage observer 集成测试（铁律 16：public API 测试必须在 tests/）
//!
//! 原测试位于 src/storage/observer_tests.rs，通过 #[cfg(test)] #[path] 内嵌引入，
//! 测试全部 public API 且使用 test_ 前缀，违反铁律 16 和 17。
//! 此处通过 crate public API 调用，重命名为行为描述式。

use pks_db::protocol::{ChangeEvent, ChangeEventType};
use pks_db::storage::observer::ObserverSystem;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// register_observer 注册的回调应在 dispatch_event 时被触发
#[test]
fn register_observer_fires_on_dispatch() {
    let observers = ObserverSystem::new();
    let count = Arc::new(AtomicUsize::new(0));
    let cc = count.clone();
    observers.register_observer("test_table", move |_e| {
        cc.fetch_add(1, Ordering::Relaxed);
    });
    observers.dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "test_table".into(),
        id: 1,
        data: HashMap::new(),
        timestamp: observers.current_timestamp(),
    });
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

/// pull_events 应返回指定时间戳之后的所有事件
#[test]
fn pull_events_returns_all_since_timestamp() {
    let observers = ObserverSystem::new();
    let ts = observers.current_timestamp();
    observers.dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "pull_test".into(),
        id: 10,
        data: HashMap::new(),
        timestamp: ts + 1,
    });
    observers.dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "pull_test".into(),
        id: 11,
        data: HashMap::new(),
        timestamp: ts + 2,
    });
    let events = observers.pull_events("pull_test", ts, 100);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].id, 10);
}

/// pull_events 的 since 参数应过滤掉旧事件
#[test]
fn pull_events_filters_by_since_param() {
    let observers = ObserverSystem::new();
    let ts = observers.current_timestamp();
    observers.dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "since_test".into(),
        id: 20,
        data: HashMap::new(),
        timestamp: ts + 1,
    });
    observers.dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "since_test".into(),
        id: 21,
        data: HashMap::new(),
        timestamp: ts + 2,
    });
    let events = observers.pull_events("since_test", ts + 1, 100);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].id, 21);
}

/// pull_events 的 limit 参数应限制返回数量
#[test]
fn pull_events_respects_limit() {
    let observers = ObserverSystem::new();
    for i in 0..10 {
        observers.dispatch_event(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "limit_test".into(),
            id: i,
            data: HashMap::new(),
            timestamp: observers.current_timestamp() + i as u64,
        });
    }
    assert_eq!(observers.pull_events("limit_test", 0, 3).len(), 3);
}

/// pull_events 对不存在的表应返回空
#[test]
fn pull_events_empty_table_returns_empty() {
    let observers = ObserverSystem::new();
    assert!(observers.pull_events("nonexistent", 0, 100).is_empty());
}

/// prune_events 应只保留最后 N 条事件
#[test]
fn prune_events_keeps_last_n() {
    let observers = ObserverSystem::new();
    for i in 0..10 {
        observers.dispatch_event(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "prune_test".into(),
            id: i,
            data: HashMap::new(),
            timestamp: observers.current_timestamp() + i as u64,
        });
    }
    observers.prune_events("prune_test", 3);
    let events = observers.pull_events("prune_test", 0, 100);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].id, 7);
}

/// 注册到 table_a 的观察者不应被 table_b 的事件触发
#[test]
fn observer_ignores_different_table() {
    let observers = ObserverSystem::new();
    let count = Arc::new(AtomicUsize::new(0));
    let cc = count.clone();
    observers.register_observer("table_a", move |_e| {
        cc.fetch_add(1, Ordering::Relaxed);
    });
    observers.dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "table_b".into(),
        id: 1,
        data: HashMap::new(),
        timestamp: observers.current_timestamp(),
    });
    assert_eq!(count.load(Ordering::Relaxed), 0);
}
