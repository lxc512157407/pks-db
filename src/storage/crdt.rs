//! CRDT — 无冲突复制数据类型
//!
//! 基于 ICLP'26 "A Datalog Framework for CRDTs" (arXiv:2605.31569)
//!
//! 为多 AI Agent 共享数据提供无冲突复制：
//!   - G-Counter：增长计数器（各副本独立递增，合并求和）
//!   - LWW-Register：最后写入胜出寄存器（时间戳裁决）
//!   - OR-Set：可观察移除集合（添加/删除不冲突）
//!   - Merge 语义：DSQP data 字段天然支持 merge
//!
//! DSQP 用法：
//! ```json
//! // 写入（自动标记时间戳和副本ID）
//! {"operation": "insert", "table": "shared", "data": {"key": "value"}, "replica_id": "agent-1"}
//!
//! // 合并（自动 CRDT merge）
//! {"operation": "merge", "table": "shared", "data": {...}, "replica_id": "agent-2"}
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// 副本 ID 类型
pub type ReplicaId = String;

/// 向量时钟（用于因果关系追踪）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VectorClock {
    /// replica_id -> counter
    pub clocks: HashMap<ReplicaId, u64>,
}

impl VectorClock {
    pub fn new() -> Self {
        VectorClock {
            clocks: HashMap::new(),
        }
    }

    /// 递增本副本的计数器
    pub fn increment(&mut self, replica_id: &str) -> u64 {
        let counter = self.clocks.entry(replica_id.to_string()).or_insert(0);
        *counter += 1;
        *counter
    }

    /// 合并另一个向量时钟（取各副本的最大值）
    pub fn merge(&mut self, other: &VectorClock) {
        for (replica, counter) in &other.clocks {
            let entry = self.clocks.entry(replica.clone()).or_insert(0);
            *entry = (*entry).max(*counter);
        }
    }

    /// 判断 self 是否 happen-before other
    pub fn happens_before(&self, other: &VectorClock) -> bool {
        // self <= other 且至少一个严格小于
        let mut strictly_less = false;
        for (replica, counter) in &self.clocks {
            let other_counter = other.clocks.get(replica).unwrap_or(&0);
            if counter > other_counter {
                return false;
            }
            if counter < other_counter {
                strictly_less = true;
            }
        }
        // 检查 other 是否有 self 没有的副本
        for replica in other.clocks.keys() {
            if !self.clocks.contains_key(replica) {
                strictly_less = true;
            }
        }
        strictly_less
    }

    /// 是否并发（无因果关系）
    pub fn is_concurrent(&self, other: &VectorClock) -> bool {
        !self.happens_before(other) && !other.happens_before(self) && self != other
    }
}

impl PartialEq for VectorClock {
    fn eq(&self, other: &Self) -> bool {
        self.clocks == other.clocks
    }
}

/// G-Counter（增长计数器）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GCounter {
    /// replica_id -> count
    pub counts: HashMap<ReplicaId, u64>,
}

impl Default for GCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl GCounter {
    pub fn new() -> Self {
        GCounter {
            counts: HashMap::new(),
        }
    }

    /// 递增本副本的计数
    pub fn increment(&mut self, replica_id: &str) -> u64 {
        let count = self.counts.entry(replica_id.to_string()).or_insert(0);
        *count += 1;
        *count
    }

    /// 获取总值
    pub fn value(&self) -> u64 {
        self.counts.values().sum()
    }

    /// 合并另一个 G-Counter（取各副本的最大值）
    pub fn merge(&mut self, other: &GCounter) {
        for (replica, count) in &other.counts {
            let entry = self.counts.entry(replica.clone()).or_insert(0);
            *entry = (*entry).max(*count);
        }
    }
}

/// LWW-Register（最后写入胜出寄存器）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LwwRegister {
    pub value: Value,
    pub timestamp: u64,
    pub replica_id: ReplicaId,
}

impl LwwRegister {
    pub fn new(value: Value, timestamp: u64, replica_id: &str) -> Self {
        LwwRegister {
            value,
            timestamp,
            replica_id: replica_id.to_string(),
        }
    }

    /// 合并：时间戳大的胜出；时间戳相同时，replica_id 字典序大的胜出
    pub fn merge(&mut self, other: &LwwRegister) {
        if other.timestamp > self.timestamp
            || (other.timestamp == self.timestamp && other.replica_id > self.replica_id)
        {
            self.value = other.value.clone();
            self.timestamp = other.timestamp;
            self.replica_id = other.replica_id.clone();
        }
    }
}

/// OR-Set（可观察移除集合）
/// 使用唯一 tag 追踪每个添加操作
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrSet {
    /// element -> set of unique tags
    pub elements: HashMap<String, Vec<String>>,
    /// 已删除的 tags（墓碑）
    pub tombstones: Vec<String>,
    /// H65: 墓碑数量上限，超过后自动 GC（防止无限增长）
    /// 默认 4096，可在 gc_tombstones 调用时覆盖
    pub max_tombstones: usize,
}

impl Default for OrSet {
    fn default() -> Self {
        Self::new()
    }
}

impl OrSet {
    pub fn new() -> Self {
        OrSet {
            elements: HashMap::new(),
            tombstones: Vec::new(),
            max_tombstones: 4096,
        }
    }

    /// 添加元素（每个添加操作有唯一 tag）
    pub fn add(&mut self, element: &str, tag: &str) {
        // 先移除墓碑
        self.remove_tombstone(tag);
        // 添加新 tag
        self.elements
            .entry(element.to_string())
            .or_default()
            .push(tag.to_string());
    }

    /// 移除元素（将所有 tag 加入墓碑）
    /// H65 修复：移除后自动检查并触发墓碑 GC
    pub fn remove(&mut self, element: &str) {
        if let Some(tags) = self.elements.remove(element) {
            self.tombstones.extend(tags);
            // H65: 超过上限时自动 GC，防止墓碑无限增长
            if self.tombstones.len() > self.max_tombstones {
                let limit = self.max_tombstones;
                self.gc_tombstones(limit);
            }
        }
    }

    /// 检查元素是否存在
    pub fn contains(&self, element: &str) -> bool {
        self.elements.contains_key(element) && !self.elements[element].is_empty()
    }

    /// 合并另一个 OR-Set
    pub fn merge(&mut self, other: &OrSet) {
        // 合并墓碑
        for tag in &other.tombstones {
            if !self.tombstones.contains(tag) {
                self.tombstones.push(tag.clone());
            }
        }

        // 合并元素
        for (element, tags) in &other.elements {
            let entry = self.elements.entry(element.clone()).or_default();
            for tag in tags {
                if !entry.contains(tag) && !self.tombstones.contains(tag) {
                    entry.push(tag.clone());
                }
            }
        }

        // 清理墓碑中的元素
        let tombstones = self.tombstones.clone();
        for (_, tags) in self.elements.iter_mut() {
            tags.retain(|t| !tombstones.contains(t));
        }
        self.elements.retain(|_, tags| !tags.is_empty());

        // H65 修复：merge 后如果墓碑超限，自动触发 GC
        if self.tombstones.len() > self.max_tombstones {
            let limit = self.max_tombstones;
            self.gc_tombstones(limit);
        }
    }

    fn remove_tombstone(&mut self, tag: &str) {
        self.tombstones.retain(|t| t != tag);
    }

    /// H65 修复：墓碑 GC — 清除已不再被任何元素引用的墓碑，
    /// 并限制墓碑总数上限防止内存无限增长。
    pub fn gc_tombstones(&mut self, max_tombstones: usize) {
        // 收集所有当前元素中引用的 tag
        let active_tags: std::collections::HashSet<&str> = self
            .elements
            .values()
            .flat_map(|tags| tags.iter().map(|t| t.as_str()))
            .collect();
        // 移除不再被引用的墓碑
        self.tombstones
            .retain(|t| active_tags.contains(t.as_str()));
        // 如果仍然超限，移除最旧的墓碑
        if self.tombstones.len() > max_tombstones {
            let excess = self.tombstones.len() - max_tombstones;
            self.tombstones.drain(0..excess);
        }
    }

    /// 返回当前墓碑数量
    pub fn tombstone_count(&self) -> usize {
        self.tombstones.len()
    }
}

/// CRDT 数据合并
///
/// 根据 data 中的 CRDT 元数据自动选择合并策略
/// H66 修复：添加递归深度限制，防止恶意嵌套 JSON 导致栈溢出
pub fn merge_data(local: &mut Value, remote: &Value, replica_id: &str) -> Value {
    merge_data_inner(local, remote, replica_id, 0, 32)
}

fn merge_data_inner(
    local: &mut Value,
    remote: &Value,
    replica_id: &str,
    depth: usize,
    max_depth: usize,
) -> Value {
    match (local, remote) {
        (Value::Object(local_map), Value::Object(remote_map)) => {
            let mut merged = local_map.clone();
            for (key, remote_val) in remote_map {
                let entry = merged.entry(key.clone()).or_insert(Value::Null);
                match entry {
                    Value::Number(n) => {
                        // 数字类型：取较大值（G-Counter 语义）
                        if let Some(rn) = remote_val.as_f64() {
                            if rn > n.as_f64().unwrap_or(0.0) {
                                *entry = remote_val.clone();
                            }
                        }
                    }
                    Value::String(_) => {
                        // 字符串类型：LWW 语义（remote 覆盖，假设 timestamp 递增）
                        *entry = remote_val.clone();
                    }
                    Value::Object(_) | Value::Array(_) => {
                        // 嵌套结构：递归合并（带深度限制）
                        if depth >= max_depth {
                            *entry = remote_val.clone();
                        } else {
                            *entry = merge_data_inner(entry, remote_val, replica_id, depth + 1, max_depth);
                        }
                    }
                    _ => {
                        *entry = remote_val.clone();
                    }
                }
            }
            Value::Object(merged)
        }
        _ => remote.clone(),
    }
}
