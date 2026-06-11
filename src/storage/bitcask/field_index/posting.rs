/// 单字段 Posting List 索引
///
/// field_value (规范化为 String) → 包含该值的 record_ptr 集合
/// 支持 insert / remove / query_eq / values / len / is_empty / clear
use std::collections::{HashMap, HashSet};

/// 单个字段的 posting list 索引
///
/// field_value (规范化为 String) → 包含该值的 record_ptr 集合
#[derive(Debug, Clone, Default)]
pub struct FieldPostingIndex {
    postings: HashMap<String, HashSet<u64>>,
}

impl FieldPostingIndex {
    /// 插入一条记录到索引
    pub fn insert(&mut self, field_value: &str, record_ptr: u64) {
        self.postings
            .entry(field_value.to_string())
            .or_default()
            .insert(record_ptr);
    }

    /// 从索引中移除一条记录
    pub fn remove(&mut self, field_value: &str, record_ptr: u64) {
        if let Some(set) = self.postings.get_mut(field_value) {
            set.remove(&record_ptr);
            if set.is_empty() {
                self.postings.remove(field_value);
            }
        }
    }

    /// 等值查询：返回匹配指定字段值的所有 record_ptr
    pub fn query_eq(&self, field_value: &str) -> HashSet<u64> {
        self.postings
            .get(field_value)
            .cloned()
            .unwrap_or_default()
    }

    /// 返回该字段所有可能的值
    pub fn values(&self) -> Vec<String> {
        self.postings.keys().cloned().collect()
    }

    /// 总记录数（去重后的 record_ptr 数）
    pub fn len(&self) -> usize {
        self.postings.values().map(|s| s.len()).sum()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.postings.is_empty()
    }

    /// 清空索引
    pub fn clear(&mut self) {
        self.postings.clear();
    }
}
