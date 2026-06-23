//! 变更事件观察者系统
//!
//! 架构：
//!   写入 → dispatch_event() → 遍历观察者 → 回调通知
//!   观察 → register_observer() → 注册到观察者列表
//!   订阅 → pull_events() → 拉取自指定时间戳以来的事件
//!
//! 两种模式：
//!   1. 推送（回调）：register_observer 注册闭包，写入时自动触发
//!   2. 拉取（轮询）：pull_events 返回缓冲区中自指定时间戳以来的事件

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::protocol::ChangeEvent;

// STATIC_OK: 原子事件序列号
static EVENT_SEQ: AtomicU64 = AtomicU64::new(1);

// S-3 TODO: instance-ize — global static 破坏多实例隔离
static EVENT_BUFFER: once_cell::sync::Lazy<RwLock<HashMap<String, Vec<ChangeEvent>>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

type ObserverCallback = Arc<dyn Fn(&ChangeEvent) + Send + Sync>;

// S-3 TODO: instance-ize — global static 破坏多实例隔离
static OBSERVERS: once_cell::sync::Lazy<RwLock<Vec<ObserverEntry>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(Vec::new()));

struct ObserverEntry {
    id: u64,
    table: String,
    #[allow(dead_code)]
    filters: Option<HashMap<String, serde_json::Value>>,
    callback: ObserverCallback,
}

/// Register observer (Push mode)
pub fn register_observer(
    table: &str,
    callback: impl Fn(&ChangeEvent) + Send + Sync + 'static,
) -> u64 {
    let id = EVENT_SEQ.fetch_add(1, Ordering::Relaxed);
    let entry = ObserverEntry {
        id,
        table: table.to_string(),
        filters: None,
        callback: Arc::new(callback),
    };
    match OBSERVERS.write() {
        Ok(mut observers) => {
            observers.push(entry);
        }
        Err(poisoned) => {
            tracing::error!("OBSERVERS 锁中毒，恢复并继续注册观察者");
            poisoned.into_inner().push(entry);
        }
    }
    id
}

/// 注册带过滤条件的观察者
///
/// 仅当事件数据包含所有过滤键值对时才触发回调。
/// 返回观察者 ID，可用于后续取消注册。
#[allow(dead_code)]
pub fn register_filtered_observer(
    table: &str,
    filters: HashMap<String, serde_json::Value>,
    callback: impl Fn(&ChangeEvent) + Send + Sync + 'static,
) -> u64 {
    let id = EVENT_SEQ.fetch_add(1, Ordering::Relaxed);
    let entry = ObserverEntry {
        id,
        table: table.to_string(),
        filters: Some(filters),
        callback: Arc::new(callback),
    };
    match OBSERVERS.write() {
        Ok(mut observers) => {
            observers.push(entry);
        }
        Err(poisoned) => {
            tracing::error!("OBSERVERS 锁中毒，恢复并继续注册观察者");
            poisoned.into_inner().push(entry);
        }
    }
    id
}

/// 取消注册观察者
///
/// 根据 ID 移除观察者，返回是否成功移除。
pub fn unregister_observer(observer_id: u64) -> bool {
    match OBSERVERS.write() {
        Ok(mut observers) => {
            let len_before = observers.len();
            observers.retain(|entry| entry.id != observer_id);
            observers.len() != len_before
        }
        Err(poisoned) => {
            tracing::error!("OBSERVERS 锁中毒，恢复并继续取消注册观察者");
            let mut observers = poisoned.into_inner();
            let len_before = observers.len();
            observers.retain(|entry| entry.id != observer_id);
            observers.len() != len_before
        }
    }
}

/// Check if event.data contains all filter key-value pairs
fn event_matches_filters(
    event: &ChangeEvent,
    filters: &HashMap<String, serde_json::Value>,
) -> bool {
    for (key, expected) in filters {
        match event.data.get(key) {
            Some(actual) if actual == expected => {}
            _ => return false,
        }
    }
    true
}

/// 分派变更事件（写入操作后调用）
///
/// 自动保留最近 10000 条事件，防止内存无限增长
const MAX_EVENTS_PER_TABLE: usize = 10000;

/// 分派变更事件到所有匹配的观察者和事件缓冲区
pub fn dispatch_event(event: ChangeEvent) {
    {
        match EVENT_BUFFER.write() {
            Ok(mut buffer) => {
                let evts = buffer.entry(event.table.clone()).or_default();
                evts.push(event.clone());
                // 自动裁剪
                if evts.len() > MAX_EVENTS_PER_TABLE {
                    evts.drain(0..evts.len() - MAX_EVENTS_PER_TABLE);
                }
            }
            Err(poisoned) => {
                tracing::error!("EVENT_BUFFER 锁中毒，恢复并继续分派事件");
                let mut buffer = poisoned.into_inner();
                let evts = buffer.entry(event.table.clone()).or_default();
                evts.push(event.clone());
                if evts.len() > MAX_EVENTS_PER_TABLE {
                    evts.drain(0..evts.len() - MAX_EVENTS_PER_TABLE);
                }
            }
        }
    }
    // B40: 先持读锁收集匹配的 callback，释放锁后再调用
    // 防止回调慢阻塞 register/unregister，且避免回调内再次 dispatch 形成死锁
    let matched_callbacks: Vec<ObserverCallback> = match OBSERVERS.read() {
        Ok(observers) => observers
            .iter()
            .filter(|entry| entry.table == event.table)
            .filter(|entry| {
                entry
                    .filters
                    .as_ref()
                    .map_or(true, |f| event_matches_filters(&event, f))
            })
            .map(|entry| entry.callback.clone())
            .collect(),
        Err(poisoned) => {
            tracing::error!("OBSERVERS 锁中毒，恢复并继续触发观察者回调");
            poisoned
                .into_inner()
                .iter()
                .filter(|entry| entry.table == event.table)
                .filter(|entry| {
                    entry
                        .filters
                        .as_ref()
                        .map_or(true, |f| event_matches_filters(&event, f))
                })
                .map(|entry| entry.callback.clone())
                .collect()
        }
    };
    // 释放读锁后安全调用外部回调
    for callback in matched_callbacks {
        callback(&event);
    }
}

/// Pull events (Pull/Subscribe mode) - returns events since timestamp
pub fn pull_events(table: &str, since: u64, limit: usize) -> Vec<ChangeEvent> {
    match EVENT_BUFFER.read() {
        Ok(buffer) => {
            match buffer.get(table) {
                Some(evts) => evts
                    .iter()
                    .filter(|e| e.timestamp > since)
                    .take(limit)
                    .cloned()
                    .collect(),
                None => vec![],
            }
        }
        Err(poisoned) => {
            tracing::error!("EVENT_BUFFER 锁中毒，恢复并继续拉取事件");
            let buffer = poisoned.into_inner();
            match buffer.get(table) {
                Some(evts) => evts
                    .iter()
                    .filter(|e| e.timestamp > since)
                    .take(limit)
                    .cloned()
                    .collect(),
                None => vec![],
            }
        }
    }
}

/// Get current event sequence number
pub fn current_timestamp() -> u64 {
    EVENT_SEQ.load(Ordering::Relaxed)
}

// ─── Push 通知队列 ───
// 每个 subscription_id 有一个独立的通知队列，dispatch_event 时自动写入
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static PUSH_QUEUES: once_cell::sync::Lazy<RwLock<HashMap<u64, Vec<ChangeEvent>>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

// B44: 跟踪 push subscription_id → observer_id 的映射，cleanup 时同时注销 observer 回调
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static PUSH_OBSERVER_MAP: once_cell::sync::Lazy<RwLock<HashMap<u64, u64>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 注册 push 订阅：创建通知队列 + 注册回调（事件自动写入队列）
pub fn register_push_subscription(
    table: &str,
    filters: Option<HashMap<String, serde_json::Value>>,
) -> u64 {
    let id = EVENT_SEQ.fetch_add(1, Ordering::Relaxed);

    // 创建通知队列
    if let Ok(mut queues) = PUSH_QUEUES.write() {
        queues.insert(id, Vec::new());
    }

    // 注册回调：事件发生时自动写入队列
    let queue_id = id;
    let cb = move |event: &ChangeEvent| {
        if let Ok(mut queues) = PUSH_QUEUES.write() {
            if let Some(q) = queues.get_mut(&queue_id) {
                // 限制每个队列最多 1000 条待推送
                if q.len() < 1000 {
                    q.push(event.clone());
                }
            }
        }
    };

    // B44: 记录 observer_id 以便后续 cleanup
    let observer_id = if let Some(f) = filters {
        register_filtered_observer(table, f, cb)
    } else {
        register_observer(table, cb)
    };
    if let Ok(mut map) = PUSH_OBSERVER_MAP.write() {
        map.insert(id, observer_id);
    }
    id
}

/// 拉取 push 队列中的待推送事件（取出并清空队列）
pub fn drain_push_events(subscription_id: u64) -> Vec<ChangeEvent> {
    if let Ok(mut queues) = PUSH_QUEUES.write() {
        if let Some(q) = queues.get_mut(&subscription_id) {
            let events = std::mem::take(&mut *q);
            return events;
        }
    }
    vec![]
}

/// 检查 push 队列是否有待推送事件
pub fn has_push_events(subscription_id: u64) -> usize {
    if let Ok(queues) = PUSH_QUEUES.read() {
        queues.get(&subscription_id).map(|q| q.len()).unwrap_or(0)
    } else {
        0
    }
}

/// 清理 push 队列（取消订阅时调用）
///
/// B44: 同时注销 observer 回调，防止 OBSERVERS 中累积未清理的回调闭包
pub fn cleanup_push_subscription(subscription_id: u64) {
    // B44: 先注销 observer 回调
    if let Ok(mut map) = PUSH_OBSERVER_MAP.write() {
        if let Some(observer_id) = map.remove(&subscription_id) {
            unregister_observer(observer_id);
        }
    }
    if let Ok(mut queues) = PUSH_QUEUES.write() {
        queues.remove(&subscription_id);
    }
}

/// 裁剪事件缓冲区
///
/// 只保留指定表最近 `keep_last` 条事件，删除更早的。
#[allow(dead_code)]
pub fn prune_events(table: &str, keep_last: usize) {
    if let Ok(mut buffer) = EVENT_BUFFER.write() {
        if let Some(evts) = buffer.get_mut(table) {
            if evts.len() > keep_last {
                evts.drain(0..evts.len() - keep_last);
            }
        }
    }
}

