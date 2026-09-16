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
//!
//! 实现成熟度: [Partial]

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
        // 边界保护：counter 达 u64::MAX 时饱和而非 panic（debug 溢出会 abort 进程）。
        *counter = counter.saturating_add(1);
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
    ///
    /// BATCH11-🔴-1 审计备注（VectorClock::happens_before 空时钟偏序）：
    /// 空向量时钟（self.clocks 为空）在因果上先于任何非空时钟，因为空时钟代表
    /// "无任何事件发生的初始状态"。当前实现正确处理该 case：
    ///   - 第一个 for 循环（self replicas）不执行；
    ///   - 第二个 for 循环（other replicas）发现 other 有 replica 而 self 无，
    ///     将 strictly_less 置为 true；
    ///   - 最终返回 true，符合"空时钟先于一切"的因果直觉。
    ///
    /// 该 fix 已存在于当前代码，审计报告描述的是修复前的行为。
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
        // 边界保护：count 达 u64::MAX 时饱和而非 panic。
        *count = count.saturating_add(1);
        *count
    }

    /// 获取总值
    ///
    /// --- BATCH11-🟠-8 审计备注（GCounter value() 溢出饱和） ---
    /// 使用 `saturating_add` 而非 `checked_add`/`wrapping_add`：多副本求和溢出时静默饱和到
    /// `u64::MAX`，不 panic 也不返回错误。设计取舍：
    ///   - 返回 `Result<u64>` 会破坏现有 API 兼容性，且所有调用方需处理溢出分支；
    ///   - `wrapping_add` 在极端场景（如 2^63 + 2^63）返回 0，对计数器语义更荒谬；
    ///   - `saturating_add` 至少保证"计数不小于任何单副本"，为可接受的下界。
    ///
    /// 当前选择：接受饱和损失，调用方若需精确大数应改用 `BigUint` 或分片计数器。
    pub fn value(&self) -> u64 {
        // 边界保护：多副本求和可能溢出，饱和到 u64::MAX 而非 panic。
        self.counts
            .values()
            .copied()
            .fold(0u64, |acc, v| acc.saturating_add(v))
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
    /// 已删除的 tags + 删除时间戳（墓碑）
    /// H65 修复：添加时间戳支持过期清理
    pub tombstones: Vec<(String, u64)>,
    /// H65: 墓碑数量上限，超过后自动 GC（防止无限增长）
    /// 默认 4096，可在 gc_tombstones 调用时覆盖
    pub max_tombstones: usize,
    /// H65 修复：墓碑过期时间（秒），0 表示不过期
    #[serde(default)]
    pub tombstone_ttl_secs: u64,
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
            tombstone_ttl_secs: 0,
        }
    }

    /// H65 修复：设置墓碑过期时间（秒）
    pub fn with_tombstone_ttl(mut self, ttl_secs: u64) -> Self {
        self.tombstone_ttl_secs = ttl_secs;
        self
    }

    /// 添加元素（每个添加操作有唯一 tag）
    pub fn add(&mut self, element: &str, tag: &str) {
        // 先移除墓碑
        self.remove_tombstone(tag);
        // 添加新 tag（去重：同一 tag 对同一元素重复 add 应幂等，
        // 否则 remove 会把重复 tag 全部入墓碑，导致 tombstone_count 虚高）
        let entry = self.elements.entry(element.to_string()).or_default();
        if !entry.contains(&tag.to_string()) {
            entry.push(tag.to_string());
        }
    }

    /// 移除元素（将所有 tag 加入墓碑）
    /// H65 修复：移除后自动检查并触发墓碑 GC
    pub fn remove(&mut self, element: &str) {
        if let Some(tags) = self.elements.remove(element) {
            let now = Self::now_secs();
            for tag in tags {
                self.tombstones.push((tag, now));
            }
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
    ///
    /// BATCH10-🔴-4 修复说明：合并顺序已修正为"先清理墓碑，再合并 remote tags"。
    /// 原实现先合并 remote tags 再清理墓碑，会导致墓碑中的 tag 被临时添加后
    /// `retain` 遗漏（已删除元素复活）。当前实现：
    /// 1. 构建 ts_index（本地墓碑位置索引）
    /// 2. 合并 remote 墓碑（更新时间戳）
    /// 3. 用 tombstoned_tags HashSet 一次性清理本地元素中的墓碑 tag
    /// 4. 合并 remote 元素时过滤掉 tombstoned_tags
    ///
    /// 保证 CRDT 收敛性：已删除元素不会被滞后副本复活。
    pub fn merge(&mut self, other: &OrSet) {
        // 审查优化：构建墓碑位置索引（tag → Vec 下标），避免每次 find 线性扫描 O(m)
        // 使用 owned String 键避免借用冲突（后续需 push 新墓碑到 self.tombstones）
        let mut ts_index: std::collections::HashMap<String, usize> = self
            .tombstones
            .iter()
            .enumerate()
            .map(|(i, (t, _))| (t.clone(), i))
            .collect();

        // 合并墓碑（保留较新的时间戳）— O(1) 查找替代 O(m) find
        for (tag, ts) in &other.tombstones {
            if let Some(&idx) = ts_index.get(tag) {
                if ts > &self.tombstones[idx].1 {
                    self.tombstones[idx].1 = *ts;
                }
            } else {
                ts_index.insert(tag.clone(), self.tombstones.len());
                self.tombstones.push((tag.clone(), *ts));
            }
        }

        // B88: 先清理本地元素中的墓碑，再合并 remote tags
        // 原顺序是先添加 remote tags 再清理墓碑，可能导致墓碑中的 tag 被临时添加后 retain 遗漏
        // 审查优化：复用 ts_index 构建 HashSet，无需重新遍历
        let tombstoned_tags: std::collections::HashSet<String> = ts_index.into_keys().collect();
        for tags in self.elements.values_mut() {
            tags.retain(|t| !tombstoned_tags.contains(t));
        }
        self.elements.retain(|_, tags| !tags.is_empty());

        // 合并元素（复用 tombstoned_tags HashSet，O(1) 查找替代 is_tombstoned 的 O(m) 扫描）
        for (element, tags) in &other.elements {
            let tags_to_add: Vec<_> = tags
                .iter()
                .filter(|tag| !tombstoned_tags.contains(*tag))
                .cloned()
                .collect();
            let entry = self.elements.entry(element.clone()).or_default();
            for tag in &tags_to_add {
                if !entry.contains(tag) {
                    entry.push(tag.clone());
                }
            }
        }

        // H65 修复：merge 后如果墓碑超限，自动触发 GC
        if self.tombstones.len() > self.max_tombstones {
            let limit = self.max_tombstones;
            self.gc_tombstones(limit);
        }
    }

    fn remove_tombstone(&mut self, tag: &str) {
        self.tombstones.retain(|(t, _)| t != tag);
    }
}

/// `merge_data` 实现已移至 `crdt_merge` 模块，此处重新导出以保持
/// `pks_db::storage::crdt::merge_data` 调用路径不变。
pub use crate::crdt_merge::merge_data;

#[cfg(test)]
mod crdt_tests {
    use super::*;

    // VectorClock 公理
    #[test]
    fn vector_clock_increment_monotonic() {
        let mut vc = VectorClock::new();
        let v1 = vc.increment("A");
        let v2 = vc.increment("A");
        assert!(v2 > v1, "同 replica 递增");
        // increment 返回 per-replica 计数：新 replica 从 1 起步
        assert_eq!(vc.increment("B"), 1, "不同 replica 各自独立计数");
    }

    #[test]
    fn vector_clock_merge_commutative() {
        let mut vc1 = VectorClock::new();
        vc1.increment("A");
        let mut vc2 = VectorClock::new();
        vc2.increment("B");
        let mut copy1 = vc1.clone();
        copy1.merge(&vc2);
        let mut copy2 = vc2.clone();
        copy2.merge(&vc1);
        assert!(!copy1.happens_before(&copy2) && !copy2.happens_before(&copy1), "并发可交换");
    }

    #[test]
    fn vector_clock_concurrent_detect() {
        let mut vc1 = VectorClock::new();
        vc1.increment("A");
        let mut vc2 = VectorClock::new();
        vc2.increment("B");
        assert!(vc1.is_concurrent(&vc2), "不同分支必并发");
    }

    // GCounter 公理
    #[test]
    fn gcounter_merge_takes_max() {
        let mut gc1 = GCounter::new();
        gc1.increment("A");
        gc1.increment("A");
        let mut gc2 = GCounter::new();
        gc2.increment("B");
        gc1.merge(&gc2);
        assert_eq!(gc1.value(), 3, "A=2 + B=1 = 3");
    }

    // LwwRegister 公理
    #[test]
    fn lww_register_merge_timestamp_wins() {
        let mut r1 = LwwRegister::new("v1".into(), 10, "A");
        let r2 = LwwRegister::new("v2".into(), 20, "A");
        r1.merge(&r2);
        assert_eq!(r1.value, "v2");
        assert_eq!(r1.timestamp, 20);
    }

    #[test]
    fn lww_register_merge_tie_breaks_by_replica_id() {
        let mut r1 = LwwRegister::new("v1".into(), 10, "A");
        let r2 = LwwRegister::new("v2".into(), 10, "B");
        r1.merge(&r2);
        assert_eq!(r1.value, "v2", "时间戳相同，replica_id B > A 胜");
    }

    // OrSet 公理
    #[test]
    fn orset_add_and_contains() {
        let mut os = OrSet::new();
        os.add("x", "tag1");
        assert!(os.contains("x"));
    }

    #[test]
    fn orset_remove_marks_tombstone() {
        let mut os = OrSet::new();
        os.add("x", "tag1");
        os.remove("x");
        assert!(!os.contains("x"), "删除后不存在");
        assert!(os.tombstone_count() > 0, "墓碑数 > 0");
    }

    #[test]
    fn orset_merge_converges() {
        // 两副本独立操作后合并，应收敛到相同状态
        let mut os1 = OrSet::new();
        os1.add("a", "1");
        os1.add("b", "2");
        let mut os2 = OrSet::new();
        os2.add("c", "3");
        os2.add("a", "4");
        // A: a,b ; B: a,c → merge 后 a,b,c
        os1.merge(&os2);
        let mut os2b = OrSet::new();
        os2b.add("c", "3");
        os2b.add("a", "4");
        let mut os1b = OrSet::new();
        os1b.add("a", "1");
        os1b.add("b", "2");
        os2b.merge(&os1b);
        assert!(os1.contains("a") && os1.contains("b") && os1.contains("c"), "A→B merge 收敛");
        assert!(os2b.contains("a") && os2b.contains("b") && os2b.contains("c"), "B→A merge 收敛");
    }

    #[test]
    fn orset_gc_tombstones_limit() {
        let mut os = OrSet::new();
        os.max_tombstones = 3;
        // 加 5 个元素再删光 → remove 内部自动触发 GC（第 4 次删除时超限）
        for i in 0..5 {
            os.add(&format!("x{}", i), &format!("t{}", i));
            os.remove(&format!("x{}", i));
        }
        // 内部自动 GC 后墓碑数不会超限
        assert!(os.tombstone_count() <= 3, "自动 GC 使墓碑数受控");
        os.gc_tombstones(1);  // 手动压到 1
        assert!(os.tombstone_count() <= 1, "手动 GC 生效");
    }
}
