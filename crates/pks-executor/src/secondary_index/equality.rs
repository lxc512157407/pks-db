//! 等值索引
//!
//! HashMap 实现的等值查询索引，O(1) 查找速度。
//! 适用于 `{"status": "active"}` 这类精确匹配查询。
//!
//! 结构：正排 `field → value → [ptr, ...]` + 反排 `ptr → [(field, value), ...]`。
//! 反排是 GSI 高基数 churn 的修复（旧实现 remove_ptr O(全索引) 遍历，唯一
//! 值递增的写删交替下累积 O(n²) 内存与延迟——中档浸泡实测 10 分钟超线性
//! 755MB→7703MB）。反向索引抄自 bitcask FieldIndexManager::reverse_index
//! 的成熟设计（M-08）。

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
    /// record_ptr → [(field_name, value), ...]——O(1) 反查定位
    reverse: HashMap<RecordPtr, Vec<(String, String)>>,
}

impl EqualityIndex {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
            reverse: HashMap::new(),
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
        self.reverse
            .entry(record_ptr)
            .or_default()
            .push((field.to_string(), value.to_string()));
    }

    /// 等值查询
    pub fn lookup(&self, field: &str, value: &str) -> &[RecordPtr] {
        self.index
            .get(field)
            .and_then(|m| m.get(value))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// 删除指定记录指针（O(该 ptr 覆盖字段数)，反向索引定位）
    pub fn remove_ptr(&mut self, record_ptr: RecordPtr) {
        let Some(entries) = self.reverse.remove(&record_ptr) else {
            return;
        };
        for (field, value) in entries {
            if let Some(field_map) = self.index.get_mut(&field) {
                if let Some(ptrs) = field_map.get_mut(&value) {
                    ptrs.retain(|p| *p != record_ptr);
                    if ptrs.is_empty() {
                        field_map.remove(&value);
                    }
                }
                if field_map.is_empty() {
                    self.index.remove(&field);
                }
            }
        }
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
        // 反向索引同步清理（region 高位提取与正排同规则）
        self.reverse
            .retain(|ptr, _| (*ptr >> 48) as u16 != region_id);
    }

    // has_field / fields / total_entries 由宏统一生成（铁律 22：消除 equality/range 重复）
    crate::impl_secondary_index_meta_methods!();
}

impl Default for EqualityIndex {
    fn default() -> Self {
        Self::new()
    }
}
