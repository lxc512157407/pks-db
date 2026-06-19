use super::*;
use crate::protocol::ChangeEventType;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

#[test]
fn test_register_and_dispatch() {
    let count = Arc::new(AtomicUsize::new(0));
    let cc = count.clone();
    register_observer("test_table", move |_e| {
        cc.fetch_add(1, Ordering::Relaxed);
    });
    dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "test_table".into(),
        id: 1,
        data: HashMap::new(),
        timestamp: current_timestamp(),
    });
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

#[test]
fn test_pull_events() {
    let ts = current_timestamp();
    dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "pull_test".into(),
        id: 10,
        data: HashMap::new(),
        timestamp: ts + 1,
    });
    dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "pull_test".into(),
        id: 11,
        data: HashMap::new(),
        timestamp: ts + 2,
    });
    let events = pull_events("pull_test", ts, 100);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].id, 10);
}

#[test]
fn test_pull_events_since() {
    let ts = current_timestamp();
    dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "since_test".into(),
        id: 20,
        data: HashMap::new(),
        timestamp: ts + 1,
    });
    dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "since_test".into(),
        id: 21,
        data: HashMap::new(),
        timestamp: ts + 2,
    });
    let events = pull_events("since_test", ts + 1, 100);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].id, 21);
}

#[test]
fn test_pull_events_limit() {
    for i in 0..10 {
        dispatch_event(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "limit_test".into(),
            id: i,
            data: HashMap::new(),
            timestamp: current_timestamp() + i as u64,
        });
    }
    assert_eq!(pull_events("limit_test", 0, 3).len(), 3);
}

#[test]
fn test_pull_events_empty_table() {
    assert!(pull_events("nonexistent", 0, 100).is_empty());
}

#[test]
fn test_prune_events() {
    for i in 0..10 {
        dispatch_event(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "prune_test".into(),
            id: i,
            data: HashMap::new(),
            timestamp: current_timestamp() + i as u64,
        });
    }
    prune_events("prune_test", 3);
    let events = pull_events("prune_test", 0, 100);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].id, 7);
}

#[test]
fn test_observer_different_table() {
    let count = Arc::new(AtomicUsize::new(0));
    let cc = count.clone();
    register_observer("table_a", move |_e| {
        cc.fetch_add(1, Ordering::Relaxed);
    });
    dispatch_event(ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "table_b".into(),
        id: 1,
        data: HashMap::new(),
        timestamp: current_timestamp(),
    });
    assert_eq!(count.load(Ordering::Relaxed), 0);
}
