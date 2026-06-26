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
        // 与 remove_ptr 一致：值被全部清空的字段也需从 index 移除，
        // 否则 has_field/fields 会报告已无数据的过期字段（铁律 9：一致性修复）。
        self.index.retain(|_, field_map| !field_map.is_empty());
    }

    // has_field / fields / total_entries 由宏统一生成（铁律 22：消除 equality/range 重复）
    crate::impl_secondary_index_meta_methods!();
}

impl Default for EqualityIndex {
    fn default() -> Self {
        Self::new()
    }
}
