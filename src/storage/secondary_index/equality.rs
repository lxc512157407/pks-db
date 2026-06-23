//! 等值索引
//!
//! HashMap 实现的等值查询索引，O(1) 查找速度。
//! 适用于 `{"status": "active"}` 这类精确匹配查询。

use super::types::RecordPtr;
use std::collections::HashMap;

/// 等值索引: field_name → value → [record_ptr, ...]
///
/// B110: 并发安全约束 — 本结构体**非线程安全**（内部使用 HashMap 无锁保护）。
/// 所有修改操作要求 `&mut self`。跨线程共享时必须由外部锁保护，
/// 当前由 `DsqpExecutor` 中的 `parking_lot::Mutex<GlobalSecondaryIndex>` 统一加锁。
#[derive(Debug, Clone)]
pub struct EqualityIndex {
    /// field_name → (value → record_ptrs)
    index: HashMap<String, HashMap<String, Vec<RecordPtr>>>,
}

impl EqualityIndex {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
        }
    }

    /// 插入一条索引记录
    pub fn insert(&mut self, field: &str, value: &str, record_ptr: RecordPtr) {
        self.index
            .entry(field.to_string())
            .or_default()
            .entry(value.to_string())
            .or_default()
            .push(record_ptr);
    }

    /// 等值查询
    pub fn lookup(&self, field: &str, value: &str) -> &[RecordPtr] {
        self.index
            .get(field)
            .and_then(|m| m.get(value))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// 检查某字段是否有索引
    pub fn has_field(&self, field: &str) -> bool {
        self.index.contains_key(field)
    }

    /// 所有已索引字段名
    pub fn fields(&self) -> Vec<&str> {
        self.index.keys().map(|s| s.as_str()).collect()
    }

    /// 删除指定记录指针
    pub fn remove_ptr(&mut self, record_ptr: RecordPtr) {
        for field_map in self.index.values_mut() {
            for ptrs in field_map.values_mut() {
                ptrs.retain(|ptr| *ptr != record_ptr);
            }
            field_map.retain(|_, ptrs| !ptrs.is_empty());
        }
        self.index.retain(|_, field_map| !field_map.is_empty());
    }

    /// 删除指定 region 的所有记录（GC 时使用）
    pub fn remove_region(&mut self, region_id: u16) {
        for field_map in self.index.values_mut() {
            for ptrs in field_map.values_mut() {
                ptrs.retain(|ptr| (*ptr >> 48) as u16 != region_id);
            }
            field_map.retain(|_, ptrs| !ptrs.is_empty());
        }
    }

    /// 条目总数
    pub fn total_entries(&self) -> usize {
        self.index
            .values()
            .map(|m| m.values().map(|v| v.len()).sum::<usize>())
            .sum()
    }
}

impl Default for EqualityIndex {
    fn default() -> Self {
        Self::new()
    }
}
