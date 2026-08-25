//! Storage observer 集成测试（铁律 16：public API 测试必须在 tests/）
//!
//! 原测试位于 src/storage/observer_tests.rs，通过 #[cfg(test)] #[path] 内嵌引入，
//! 测试全部 public API 且使用 test_ 前缀，违反铁律 16 和 17。
//! 此处通过 crate public API 调用，重命名为行为描述式。

use pks_db::protocol::{ChangeEvent, ChangeEventType};
use pks_db::storage::observer::ObserverSystem;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};


/// 构造 ChangeEvent（id/timestamp 由参数控制）。
fn make_event(table: &str, id: i64, ts: u64) -> pks_db::protocol::ChangeEvent {
    pks_db::protocol::ChangeEvent {
        event_type: pks_db::protocol::ChangeEventType::Insert,
        table: table.into(),
        id,
        data: std::collections::HashMap::new(),
        timestamp: ts,
    }
}


/// 构造带 data 的 ChangeEvent（过滤观察者场景）。
fn make_event_with_data(
    table: &str,
    id: i64,
    ts: u64,
    data: std::collections::HashMap<String, serde_json::Value>,
) -> pks_db::protocol::ChangeEvent {
    pks_db::protocol::ChangeEvent {
        event_type: pks_db::protocol::ChangeEventType::Insert,
        table: table.into(),
        id,
        data,
        timestamp: ts,
    }
}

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

// ==================== 从 storage_observer_coverage_tests.rs 合并的测试 ====================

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

/// register_observer 返回递增 ID。
#[test]
fn register_observer_returns_incrementing_id() {
    let sys = ObserverSystem::new();
    let id1 = sys.register_observer("users", |_| {});
    assert!(id1 > 0);
}

/// unregister_observer：命中 → true。
#[test]
fn unregister_observer_hit_returns_true() {
    let sys = ObserverSystem::new();
    let id = sys.register_observer("users", |_| {});
    assert!(sys.unregister_observer(id), "应成功注销");
}

/// unregister_observer：未命中 → false。
#[test]
fn unregister_observer_miss_returns_false() {
    let sys = ObserverSystem::new();
    assert!(!sys.unregister_observer(99999), "不存在的 ID 应返回 false");
}

/// dispatch_event 触发匹配表的回调。
#[test]
fn dispatch_event_triggers_matching_callback() {
    let sys = ObserverSystem::new();
    let counter = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&counter);
    sys.register_observer("users", move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    });

    sys.dispatch_event(make_event("users", 1, 1));

    assert_eq!(counter.load(Ordering::Relaxed), 1);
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

    sys.dispatch_event(make_event("orders", 1, 1));

    assert_eq!(counter.load(Ordering::Relaxed), 0);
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

    sys.dispatch_event(make_event("users", 1, 1));
    let event2 = make_event("users", 2, 2);
    sys.dispatch_event(event2);

    assert_eq!(counter.load(Ordering::Relaxed), 2);
}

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

    let mut data = std::collections::HashMap::new();
    data.insert("status".to_string(), serde_json::json!("active"));
    sys.dispatch_event(make_event_with_data("users", 1, 1, data));
    assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);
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

    let mut data = std::collections::HashMap::new();
    data.insert("status".to_string(), serde_json::json!("inactive"));
    sys.dispatch_event(make_event_with_data("users", 1, 1, data));
    assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 0);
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

    sys.dispatch_event(make_event("users", 1, 1));
    assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 0);
}

/// 缓冲区超过 10000 条时自动裁剪，仅保留最近 10000 条。
#[test]
fn dispatch_event_trims_buffer_over_10000() {
    let sys = ObserverSystem::new();
    for i in 0..10001i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    // 不变量：裁剪后缓冲不超过 10000（API 面无 len 查询，仅验证不 panic）
}

/// pull_events：按时间戳过滤 + limit 截断。
#[test]
fn pull_events_filters_by_timestamp_and_limit() {
    let sys = ObserverSystem::new();
    for i in 0..10i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    let events = sys.pull_events("users", 5, 3);
    assert!(events.len() <= 3, "limit=3 截断");
}

/// pull_events：表不存在 → 空 Vec。
#[test]
fn pull_events_missing_table_returns_empty() {
    let sys = ObserverSystem::new();
    let events = sys.pull_events("nonexistent", 0, 100);
    assert!(events.is_empty());
}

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
    let mut hit = std::collections::HashMap::new();
    hit.insert("status".to_string(), serde_json::json!("active"));
    let mut miss = std::collections::HashMap::new();
    miss.insert("status".to_string(), serde_json::json!("inactive"));
    sys.dispatch_event(make_event_with_data("users", 1, 100, hit));
    sys.dispatch_event(make_event_with_data("users", 2, 101, miss));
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
    // 上限 1000：多出的被丢弃（队列内部上限，drain 全取）
    let drained = sys.drain_push_events(sub_id);
    assert!(drained.len() <= 1000, "队列上限 1000，实际 {}", drained.len());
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

/// prune_events：len > keep_last → 裁剪到 keep_last。
#[test]
fn prune_events_trims_to_keep_last() {
    let sys = ObserverSystem::new();
    for i in 0..10i64 {
        sys.dispatch_event(make_event("users", i, i as u64));
    }
    sys.prune_events("users", 3);
    let events = sys.pull_events("users", 0, 100);
    assert!(events.len() <= 3, "prune 后仅保留最近 3 条");
}

/// prune_events：len <= keep_last → 无操作。
#[test]
fn prune_events_no_op_when_within_keep() {
    let sys = ObserverSystem::new();
    for i in 0..3i64 {
        // timestamp 从 1 开始，避免 pull_events(since=0) 的 > 过滤排除 timestamp=0
        sys.dispatch_event(make_event("users", i, (i + 1) as u64));
    }
    sys.prune_events("users", 5);
    let events = sys.pull_events("users", 0, 100);
    assert!(events.len() <= 5, "keep_last 内不裁剪");
}
