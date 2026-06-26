//! 全局二级索引
//!
//! 组合等值索引 + 范围索引，提供跨 Region 的查询加速。
//! 查询路由：
//! - 等值条件 → EqualityIndex O(1)
//! - 范围条件 → RangeIndex O(log n + k)
//! - 两者交集 → 最终结果

use super::equality::EqualityIndex;
use super::range::RangeIndex;
use super::types::RecordPtr;
use std::collections::HashSet;

/// 全局二级索引
#[derive(Debug, Clone)]
pub struct GlobalSecondaryIndex {
    /// 等值索引
    pub equality: EqualityIndex,
    /// 范围索引
    pub range: RangeIndex,
    /// H13 修复：已初始化表集合，避免对后续表跳过全表扫描
    initialized_tables: HashSet<String>,
}

impl GlobalSecondaryIndex {
    pub fn new() -> Self {
        Self {
            equality: EqualityIndex::new(),
            range: RangeIndex::new(),
            initialized_tables: HashSet::new(),
        }
    }

    /// H13 修复：按表检查是否已初始化
    pub fn is_table_initialized(&self, table: &str) -> bool {
        self.initialized_tables.contains(table)
    }

    /// H13 修复：标记表已初始化
    pub fn mark_table_initialized(&mut self, table: &str) {
        self.initialized_tables.insert(table.to_string());
    }

    /// 从 Seal Region 的记录批量构建索引
    pub fn build_from_records(
        &mut self,
        records: impl IntoIterator<Item = (String, String, Option<f64>, RecordPtr)>,
    ) {
        for (field, str_val, num_val, ptr) in records {
            self.equality.insert(&field, &str_val, ptr);
            if let Some(n) = num_val {
                self.range.insert(&field, n, ptr);
            }
        }
    }

    /// 删除指定记录指针的所有索引条目
    pub fn remove_ptr(&mut self, ptr: RecordPtr) {
        self.equality.remove_ptr(ptr);
        self.range.remove_ptr(ptr);
    }

    /// 删除指定 region 的所有索引条目
    pub fn remove_region(&mut self, region_id: u16) {
        self.equality.remove_region(region_id);
        self.range.remove_region(region_id);
    }

    /// 总条目数
    pub fn total_entries(&self) -> usize {
        self.equality.total_entries() + self.range.total_entries()
    }

    /// 内存占用估算（字节）
    pub fn memory_usage(&self) -> usize {
        self.total_entries() * (8 + 32)
    }
}

impl Default for GlobalSecondaryIndex {
    fn default() -> Self {
        Self::new()
    }
}
