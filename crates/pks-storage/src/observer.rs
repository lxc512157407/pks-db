//! 变更事件观察者系统（B126: 实例化 — 替代全局 static）
//!
//! 架构：
//!   写入 → ObserverSystem::dispatch_event() → 遍历观察者 → 回调通知
//!   观察 → ObserverSystem::register_observer() → 注册到观察者列表
//!   订阅 → ObserverSystem::pull_events() → 拉取自指定时间戳以来的事件
//!
//! 两种模式：
//!   1. 推送（回调）：register_observer 注册闭包，写入时自动触发
//!   2. 拉取（轮询）：pull_events 返回缓冲区中自指定时间戳以来的事件
//!
//! B126: 所有状态迁移至 ObserverSystem 实例，由 DsqpExecutor 持有，
//! 实现多实例隔离。EVENT_SEQ 保留为全局原子计数器（仅用于 ID 生成，无数据竞争风险）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use pks_common::error::PksResult;
use pks_common::change_event::ChangeEvent;

// STATIC_OK: 原子事件序列号 — 仅用于生成唯一 ID，无数据竞争风险
static EVENT_SEQ: AtomicU64 = AtomicU64::new(1);

type ObserverCallback = Arc<dyn Fn(&ChangeEvent) + Send + Sync>;

struct ObserverEntry {
    id: u64,
    table: String,
    #[allow(dead_code)]
    filters: Option<HashMap<String, serde_json::Value>>,
    callback: ObserverCallback,
}

/// B126: 观察者系统实例 — 持有所有事件/观察者/push 队列状态
///
/// 由 `DsqpExecutor` 持有 `Arc<ObserverSystem>`，实现多实例隔离。
/// 每个数据库实例拥有独立的观察者和事件缓冲区。
pub struct ObserverSystem {
    event_buffer: RwLock<HashMap<String, Vec<ChangeEvent>>>,
    observers: RwLock<Vec<ObserverEntry>>,
    push_queues: RwLock<HashMap<u64, Vec<ChangeEvent>>>,
    push_observer_map: RwLock<HashMap<u64, u64>>,
    /// DSQP v1.6 §2.8：subscription_id → table 映射。poll/stop 的 wire 上只带
    /// subscription_id 不带 table（spec 形态），拉取需按表定位事件缓冲，注册时
    /// 记录、反查还原。
    subscription_tables: RwLock<HashMap<u64, String>>,
}

impl Default for ObserverSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl ObserverSystem {
    pub fn new() -> Self {
        Self {
            event_buffer: RwLock::new(HashMap::new()),
            observers: RwLock::new(Vec::new()),
            push_queues: RwLock::new(HashMap::new()),
            push_observer_map: RwLock::new(HashMap::new()),
            subscription_tables: RwLock::new(HashMap::new()),
        }
    }

    /// DSQP v1.6 §2.8：按 subscription_id 反查订阅表名（poll 拉取定位事件缓冲用）。
    /// 未知订阅返回 None。
    pub fn subscription_table(&self, subscription_id: u64) -> Option<String> {
        pks_common::lock_util::read_or_recover(&self.subscription_tables)
            .get(&subscription_id)
            .cloned()
    }

    /// 公开事件缓冲区访问器（CDC / 订阅拉取使用）
    pub fn event_buffer(
        &self,
    ) -> &std::sync::RwLock<std::collections::HashMap<String, Vec<ChangeEvent>>>
    {
        &self.event_buffer
    }

    /// Register observer (Push mode)
    pub fn register_observer(
        &self,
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
        pks_common::lock_util::write_or_recover(&self.observers).push(entry);
        id
    }

    /// 注册带过滤条件的观察者
    #[allow(dead_code)]
    pub fn register_filtered_observer(
        &self,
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
        pks_common::lock_util::write_or_recover(&self.observers).push(entry);
        id
    }

    /// 取消注册观察者
    pub fn unregister_observer(&self, observer_id: u64) -> bool {
        let mut observers = pks_common::lock_util::write_or_recover(&self.observers);
        let len_before = observers.len();
        observers.retain(|entry| entry.id != observer_id);
        observers.len() != len_before
    }

    /// 分派变更事件到所有匹配的观察者和事件缓冲区
    ///
    /// 自动保留最近 10000 条事件，防止内存无限增长
    pub fn dispatch_event(&self, event: ChangeEvent) {
        const MAX_EVENTS_PER_TABLE: usize = 10000;
        {
            let mut buffer = pks_common::lock_util::write_or_recover(&self.event_buffer);
            let evts = buffer.entry(event.table.clone()).or_default();
            evts.push(event.clone());
            if evts.len() > MAX_EVENTS_PER_TABLE {
                evts.drain(0..evts.len() - MAX_EVENTS_PER_TABLE);
            }
        }
        // B40: 先持读锁收集匹配的 callback，释放锁后再调用
        let matched_callbacks: Vec<ObserverCallback> = {
            let observers = pks_common::lock_util::read_or_recover(&self.observers);
            observers
                .iter()
                .filter(|entry| entry.table == event.table)
                .filter(|entry| {
                    entry
                        .filters
                        .as_ref()
                        .is_none_or(|f| event_matches_filters(&event, f))
                })
                .map(|entry| entry.callback.clone())
                .collect()
        };
        for callback in matched_callbacks {
            callback(&event);
        }
    }

    /// Pull events (Pull/Subscribe mode) - returns events since timestamp
    pub fn pull_events(&self, table: &str, since: u64, limit: usize) -> Vec<ChangeEvent> {
        let buffer = pks_common::lock_util::read_or_recover(&self.event_buffer);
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

    /// Get current event sequence number
    pub fn current_timestamp(&self) -> u64 {
        EVENT_SEQ.load(Ordering::Relaxed)
    }

    /// 为变更事件分配单调递增的时间戳（fetch_add 保证唯一）。
    ///
    /// 此前 dispatch 侧用 `current_timestamp()`（只读水位）——多个连续事件
    /// 共享同一 timestamp，`since` 游标按 `> since` 过滤时同水位事件被吞
    ///（latest_id 推进后紧随其后的事件不可见）。事件构造必须走本方法。
    pub fn next_event_timestamp(&self) -> u64 {
        EVENT_SEQ.fetch_add(1, Ordering::Relaxed)
    }

    // ─── Push 通知队列 ───

    /// spec §10.3.4：单 Agent 并发 watch 订阅数上限 50（防订阅风暴耗尽内存）
    pub const MAX_PUSH_SUBSCRIPTIONS: usize = 50;

    /// 注册 push 订阅：创建通知队列 + 注册回调（事件自动写入队列）。
    /// 活跃订阅（队列未清理）超 MAX_PUSH_SUBSCRIPTIONS 拒绝——stop 的
    /// cleanup_push_subscription 释放名额。
    pub fn register_push_subscription(
        self: &Arc<Self>,
        table: &str,
        filters: Option<HashMap<String, serde_json::Value>>,
    ) -> PksResult<u64> {
        {
            let queues = pks_common::lock_util::read_or_recover(&self.push_queues);
            if queues.len() >= Self::MAX_PUSH_SUBSCRIPTIONS {
                return Err(pks_common::error::PksError::CapacityExceeded(format!(
                    "push subscription count {} exceeds limit {} (stop unused subscriptions)",
                    queues.len(),
                    Self::MAX_PUSH_SUBSCRIPTIONS
                )));
            }
        }
        let id = EVENT_SEQ.fetch_add(1, Ordering::Relaxed);
        pks_common::lock_util::write_or_recover(&self.push_queues).insert(id, Vec::new());

        let queue_id = id;
        let this = Arc::clone(self);
        let cb = move |event: &ChangeEvent| {
            let mut queues = pks_common::lock_util::write_or_recover(&this.push_queues);
            if let Some(q) = queues.get_mut(&queue_id)
                && q.len() < 1000
            {
                q.push(event.clone());
            }
        };

        let observer_id = if let Some(f) = filters {
            self.register_filtered_observer(table, f, cb)
        } else {
            self.register_observer(table, cb)
        };
        pks_common::lock_util::write_or_recover(&self.push_observer_map).insert(id, observer_id);
        pks_common::lock_util::write_or_recover(&self.subscription_tables)
            .insert(id, table.to_string());
        Ok(id)
    }

    /// 拉取 push 队列中的待推送事件（取出并清空队列）
    ///
    /// 注意：subscription_id 是全局自增计数器，当前未绑定到用户/会话。
    /// 在单 API key 模式下（当前默认鉴权模式）不存在 IDOR 问题——所有请求共享同一 key。
    /// 未来引入多用户/多租户时，需在此处校验 subscription_id 归属。
    pub fn drain_push_events(&self, subscription_id: u64) -> Vec<ChangeEvent> {
        let mut queues = pks_common::lock_util::write_or_recover(&self.push_queues);
        queues
            .get_mut(&subscription_id)
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// 检查 push 队列是否有待推送事件
    pub fn has_push_events(&self, subscription_id: u64) -> usize {
        let queues = pks_common::lock_util::read_or_recover(&self.push_queues);
        queues.get(&subscription_id).map(|q| q.len()).unwrap_or(0)
    }

    /// 清理 push 队列（取消订阅时调用）
    pub fn cleanup_push_subscription(&self, subscription_id: u64) {
        let observer_id = {
            let mut map = pks_common::lock_util::write_or_recover(&self.push_observer_map);
            map.remove(&subscription_id)
        };
        if let Some(observer_id) = observer_id {
            self.unregister_observer(observer_id);
        }
        pks_common::lock_util::write_or_recover(&self.push_queues).remove(&subscription_id);
        pks_common::lock_util::write_or_recover(&self.subscription_tables)
            .remove(&subscription_id);
    }

    /// 裁剪事件缓冲区
    #[allow(dead_code)]
    pub fn prune_events(&self, table: &str, keep_last: usize) {
        let mut buffer = pks_common::lock_util::write_or_recover(&self.event_buffer);
        if let Some(evts) = buffer.get_mut(table)
            && evts.len() > keep_last
        {
            evts.drain(0..evts.len() - keep_last);
        }
    }
}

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
