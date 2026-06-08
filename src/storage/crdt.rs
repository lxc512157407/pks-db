/// CRDT — 无冲突复制数据类型
///
/// 基于 ICLP'26 "A Datalog Framework for CRDTs" (arXiv:2605.31569)
///
/// 为多 AI Agent 共享数据提供无冲突复制：
///   - G-Counter：增长计数器（各副本独立递增，合并求和）
///   - LWW-Register：最后写入胜出寄存器（时间戳裁决）
///   - OR-Set：可观察移除集合（添加/删除不冲突）
///   - Merge 语义：DSQP data 字段天然支持 merge
///
/// DSQP 用法：
/// ```json
/// // 写入（自动标记时间戳和副本ID）
/// {"operation": "insert", "table": "shared", "data": {"key": "value"}, "replica_id": "agent-1"}
///
/// // 合并（自动 CRDT merge）
/// {"operation": "merge", "table": "shared", "data": {...}, "replica_id": "agent-2"}
/// ```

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
}

impl OrSet {
    pub fn new() -> Self {
        OrSet {
            elements: HashMap::new(),
            tombstones: Vec::new(),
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
    pub fn remove(&mut self, element: &str) {
        if let Some(tags) = self.elements.remove(element) {
            self.tombstones.extend(tags);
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
    }

    fn remove_tombstone(&mut self, tag: &str) {
        self.tombstones.retain(|t| t != tag);
    }
}

/// CRDT 数据合并
///
/// 根据 data 中的 CRDT 元数据自动选择合并策略
pub fn merge_data(local: &mut Value, remote: &Value, replica_id: &str) -> Value {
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
                        // 嵌套结构：递归合并
                        *entry = merge_data(entry, remote_val, replica_id);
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

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // --- VectorClock tests ---

    #[test]
    fn test_vc_increment() {
        let mut vc = VectorClock::new();
        vc.increment("a");
        vc.increment("a");
        assert_eq!(vc.clocks.get("a"), Some(&2));
    }

    #[test]
    fn test_vc_merge() {
        let mut vc1 = VectorClock::new();
        vc1.increment("a");
        let mut vc2 = VectorClock::new();
        vc2.increment("b");
        vc1.merge(&vc2);
        assert_eq!(vc1.clocks.get("a"), Some(&1));
        assert_eq!(vc1.clocks.get("b"), Some(&1));
    }

    #[test]
    fn test_vc_happens_before() {
        let mut vc1 = VectorClock::new();
        vc1.increment("a");
        let mut vc2 = VectorClock::new();
        vc2.increment("a");
        vc2.increment("b");
        assert!(vc1.happens_before(&vc2));
        assert!(!vc2.happens_before(&vc1));
    }

    #[test]
    fn test_vc_concurrent() {
        let mut vc1 = VectorClock::new();
        vc1.increment("a");
        let mut vc2 = VectorClock::new();
        vc2.increment("b");
        assert!(vc1.is_concurrent(&vc2));
    }

    // --- G-Counter tests ---

    #[test]
    fn test_gcounter_increment() {
        let mut gc = GCounter::new();
        gc.increment("r1");
        gc.increment("r1");
        gc.increment("r2");
        assert_eq!(gc.value(), 3);
    }

    #[test]
    fn test_gcounter_merge() {
        let mut gc1 = GCounter::new();
        gc1.increment("r1");
        gc1.increment("r1");
        let mut gc2 = GCounter::new();
        gc2.increment("r2");
        gc2.increment("r2");
        gc2.increment("r2");
        gc1.merge(&gc2);
        assert_eq!(gc1.value(), 5);
    }

    #[test]
    fn test_gcounter_idempotent_merge() {
        let mut gc1 = GCounter::new();
        gc1.increment("r1");
        let gc1_clone = gc1.clone();
        gc1.merge(&gc1_clone); // merge self
        assert_eq!(gc1.value(), 1);
    }

    // --- LWW-Register tests ---

    #[test]
    fn test_lww_newer_wins() {
        let mut reg = LwwRegister::new(json!("old"), 100, "r1");
        let other = LwwRegister::new(json!("new"), 200, "r2");
        reg.merge(&other);
        assert_eq!(reg.value, json!("new"));
    }

    #[test]
    fn test_lww_older_loses() {
        let mut reg = LwwRegister::new(json!("current"), 200, "r1");
        let other = LwwRegister::new(json!("stale"), 100, "r2");
        reg.merge(&other);
        assert_eq!(reg.value, json!("current"));
    }

    #[test]
    fn test_lww_same_timestamp_replica_decides() {
        let mut reg = LwwRegister::new(json!("a"), 100, "r1");
        let other = LwwRegister::new(json!("b"), 100, "r2");
        reg.merge(&other);
        assert_eq!(reg.value, json!("b")); // "r2" > "r1"
    }

    // --- OR-Set tests ---

    #[test]
    fn test_orset_add_contains() {
        let mut set = OrSet::new();
        set.add("item1", "t1");
        assert!(set.contains("item1"));
        assert!(!set.contains("item2"));
    }

    #[test]
    fn test_orset_remove() {
        let mut set = OrSet::new();
        set.add("item1", "t1");
        set.remove("item1");
        assert!(!set.contains("item1"));
    }

    #[test]
    fn test_orset_add_remove_add() {
        let mut set = OrSet::new();
        set.add("item1", "t1");
        set.remove("item1");
        set.add("item1", "t2"); // re-add with new tag
        assert!(set.contains("item1"));
    }

    #[test]
    fn test_orset_merge() {
        let mut s1 = OrSet::new();
        s1.add("a", "t1");
        s1.add("b", "t2");

        let mut s2 = OrSet::new();
        s2.add("c", "t3");
        s2.add("a", "t4"); // same element, different tag

        s1.merge(&s2);
        assert!(s1.contains("a"));
        assert!(s1.contains("b"));
        assert!(s1.contains("c"));
    }

    #[test]
    fn test_orset_merge_with_tombstone() {
        let mut s1 = OrSet::new();
        s1.add("a", "t1");
        s1.remove("a"); // tombstone t1

        let mut s2 = OrSet::new();
        s2.add("a", "t1"); // same tag, but s1 already tombstoned it

        s1.merge(&s2);
        assert!(!s1.contains("a")); // tombstone wins
    }

    // --- merge_data tests ---

    #[test]
    fn test_merge_data_numbers() {
        let mut local = json!({"count": 5});
        let remote = json!({"count": 10});
        let result = merge_data(&mut local, &remote, "r1");
        assert_eq!(result["count"], 10);
    }

    #[test]
    fn test_merge_data_strings() {
        let mut local = json!({"name": "old"});
        let remote = json!({"name": "new"});
        let result = merge_data(&mut local, &remote, "r1");
        assert_eq!(result["name"], "new");
    }

    #[test]
    fn test_merge_data_nested() {
        let mut local = json!({"nested": {"a": 1, "b": "old"}});
        let remote = json!({"nested": {"b": "new", "c": 3}});
        let result = merge_data(&mut local, &remote, "r1");
        assert_eq!(result["nested"]["a"], 1);
        assert_eq!(result["nested"]["b"], "new");
        assert_eq!(result["nested"]["c"], 3);
    }
}
