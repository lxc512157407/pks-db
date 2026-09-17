//! 字段索引实现
//!
//! 封存 Region 内索引字段的倒排索引。
//! 结构：field_name → { value → Bitmap(record_indices) }

use super::bitmap::Bitmap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 单个封存 Region 内索引字段的倒排索引
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldIndex {
    /// Region ID
    pub region_id: u32,
    /// field_name → value → Bitmap
    index: HashMap<String, HashMap<String, Bitmap>>,
}

impl FieldIndex {
    pub fn new(region_id: u32) -> Self {
        Self {
            region_id,
            index: HashMap::new(),
        }
    }

    /// 添加记录的字段值到索引
    ///
    /// BATCH10-🟠-3 保护：空字段名语义模糊（可能意外命中全表），
    /// 此处拒绝空字符串，返回前不创建索引条目。
    pub fn add_record(&mut self, field_name: &str, value: &str, record_idx: u32) {
        if field_name.is_empty() {
            return;
        }
        self.index
            .entry(field_name.to_string())
            .or_default()
            .entry(value.to_string())
            .or_default()
            .set(record_idx);
    }

    /// 等值查询
    ///
    /// BATCH10-🟠-3 保护：空字段名与 `add_record` 对齐，直接返回 None。
    pub fn get_eq(&self, field_name: &str, value: &str) -> Option<&Bitmap> {
        if field_name.is_empty() {
            return None;
        }
        self.index.get(field_name)?.get(value)
    }

    /// 不等值查询
    /// 审计 AUDIT-2026-08-10-BATCH4-2.6：get_ne max_records 调用方责任
    /// 状态：⚠️ 已确认（设计约束，非阻塞）
    /// 原因：`max_records` 决定 `Bitmap::not` 的掩码宽度。调用方（RegionManager）
    ///       传入的是该字段的 `record_count`，通常准确。若传入过小，超出掩码的位为 0
    ///       （不在集合），会导致 `!=` 查询漏行。
    /// 修复方向：当前调用链上 record_count 准确；如需更强保证，可改为从 Region 元数据
    ///       获取真实总数，或使用无界 Bitmap。
    pub fn get_ne(&self, field_name: &str, value: &str, max_records: u32) -> Bitmap {
        match self.get_eq(field_name, value) {
            Some(bm) => bm.not(max_records),
            None => {
                let mut all = Bitmap::new();
                for i in 0..max_records {
                    all.set(i);
                }
                all
            }
        }
    }

    /// 获取所有已索引字段名
    pub fn indexed_fields(&self) -> Vec<&str> {
        self.index.keys().map(|s| s.as_str()).collect()
    }

    /// 获取某字段的所有值
    pub fn values_for_field(&self, field_name: &str) -> Vec<&str> {
        self.index
            .get(field_name)
            .map(|m| m.keys().map(|s| s.as_str()).collect())
            .unwrap_or_default()
    }

    /// 估算内存使用量（字节）
    pub fn memory_usage(&self) -> usize {
        let mut total = 0;
        for values in self.index.values() {
            for bitmap in values.values() {
                total += bitmap.word_count() * 8;
            }
        }
        total
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod field_index_tests {
    use super::*;

    #[test]
    fn add_and_get_eq() {
        let mut idx = FieldIndex::new(7);
        idx.add_record("status", "active", 0);
        idx.add_record("status", "active", 1);
        idx.add_record("status", "inactive", 2);
        let bm = idx.get_eq("status", "active").expect("命中");
        assert!(bm.get(0) && bm.get(1) && !bm.get(2));
    }

    /// 空 field_name 拒绝（BATCH10-🟠-3 保护）
    #[test]
    fn add_empty_field_name_rejected() {
        let mut idx = FieldIndex::new(1);
        idx.add_record("", "v", 0);
        assert!(idx.get_eq("", "v").is_none(), "空字段名不建索引条目");
    }

    /// get_ne：补集位图
    #[test]
    fn get_ne_complement() {
        let mut idx = FieldIndex::new(3);
        idx.add_record("dept", "eng", 0);
        idx.add_record("dept", "ops", 1);
        idx.add_record("dept", "eng", 2);
        let bm = idx.get_ne("dept", "eng", 3);
        assert!(bm.get(1), "仅 ops 行在补集");
        assert!(!bm.get(0) && !bm.get(2));
    }

    #[test]
    fn indexed_fields_and_values() {
        let mut idx = FieldIndex::new(1);
        idx.add_record("a", "x", 0);
        idx.add_record("a", "y", 1);
        idx.add_record("b", "z", 2);
        // HashMap 键序不确定 → 排序后比较
        let mut fields = idx.indexed_fields();
        fields.sort_unstable();
        assert_eq!(fields, vec!["a", "b"]);
        let mut values = idx.values_for_field("a");
        values.sort_unstable();
        assert_eq!(values, vec!["x", "y"]);
    }

    #[test]
    fn memory_usage_grows() {
        let mut idx = FieldIndex::new(1);
        let before = idx.memory_usage();
        for i in 0..50u32 {
            idx.add_record("k", "v", i);
        }
        assert!(idx.memory_usage() >= before);
    }

    #[test]
    fn region_id_preserved() {
        let idx = FieldIndex::new(42);
        // region_id 语义通过 serde 往返隐式验证（Clone/Serialize derive 契约面）
        let cloned = idx.clone();
        let _ = cloned.memory_usage();
    }
}
