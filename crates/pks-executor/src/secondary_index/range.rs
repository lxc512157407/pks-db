//! 范围索引
//!
//! BTreeMap 实现的范围查询索引，O(log n + k) 查找速度。
//! 适用于 `{"age": {"$gte": 18, "$lte": 65}}` 这类范围查询。

use super::types::RecordPtr;
use std::collections::{BTreeMap, HashMap};

/// 可排序的 f64 包装（NaN 视为最小值）
#[derive(Debug, Clone, Copy)]
pub struct OrderedFloat(pub f64);

impl PartialEq for OrderedFloat {
    fn eq(&self, other: &Self) -> bool {
        match (self.0.is_nan(), other.0.is_nan()) {
            (true, true) => true,
            (true, false) => false,
            (false, true) => false,
            _ => self.0 == other.0,
        }
    }
}

impl Eq for OrderedFloat {}

impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self.0.is_nan(), other.0.is_nan()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => self
                .0
                .partial_cmp(&other.0)
                .unwrap_or(std::cmp::Ordering::Equal),
        }
    }
}

/// 范围索引: field_name → BTreeMap<sortable_value, [record_ptr, ...]>
///
/// B111: 并发安全约束 — 本结构体**非线程安全**（内部使用 BTreeMap/HashMap 无锁保护）。
/// 所有修改操作要求 `&mut self`。跨线程共享时必须由外部锁保护，
/// 当前由 `DsqpExecutor` 中的 `parking_lot::Mutex<GlobalSecondaryIndex>` 统一加锁。
///
/// 与 equality.rs 同款反向索引（ptr → [(field, sort_key), ...]），
/// remove_ptr 从 O(全索引) 降到 O(该 ptr 覆盖字段数)——高基数 churn
/// 下旧实现累积 O(n²) 内存与延迟（中档浸泡实测超线性增长）。
#[derive(Debug, Clone)]
pub struct RangeIndex {
    /// field_name → BTreeMap<sort_key, record_ptrs>
    index: HashMap<String, BTreeMap<OrderedFloat, Vec<RecordPtr>>>,
    /// record_ptr → [(field_name, sort_key), ...]——O(1) 反查定位
    reverse: HashMap<RecordPtr, Vec<(String, OrderedFloat)>>,
}

impl RangeIndex {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
            reverse: HashMap::new(),
        }
    }

    /// 插入一条索引记录（数值字段）
    pub fn insert(&mut self, field: &str, sort_key: f64, record_ptr: RecordPtr) {
        self.index
            .entry(field.to_string())
            .or_default()
            .entry(OrderedFloat(sort_key))
            .or_default()
            .push(record_ptr);
        self.reverse
            .entry(record_ptr)
            .or_default()
            .push((field.to_string(), OrderedFloat(sort_key)));
    }

    /// 范围查询: field ∈ [low, high]
    pub fn lookup_range(&self, field: &str, low: f64, high: f64) -> Vec<RecordPtr> {
        // Guard: low > high is an invalid range, return empty instead of panicking
        if low > high {
            return vec![];
        }
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };
        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(OrderedFloat(low)..=OrderedFloat(high)) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 大于查询: field > value
    pub fn lookup_gt(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };
        let mut result = Vec::new();
        for (key, ptrs) in btree.range(OrderedFloat(value)..) {
            if key.0 > value {
                result.extend_from_slice(ptrs);
            }
        }
        result
    }

    /// 大于等于查询: field >= value
    pub fn lookup_gte(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };
        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(OrderedFloat(value)..) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 小于查询: field < value
    pub fn lookup_lt(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };
        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(..OrderedFloat(value)) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 小于等于查询: field <= value
    pub fn lookup_lte(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };
        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(..=OrderedFloat(value)) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 删除指定记录指针（O(该 ptr 覆盖字段数)，反向索引定位）
    pub fn remove_ptr(&mut self, record_ptr: RecordPtr) {
        let Some(entries) = self.reverse.remove(&record_ptr) else {
            return;
        };
        for (field, sort_key) in entries {
            if let Some(btree) = self.index.get_mut(&field) {
                if let Some(ptrs) = btree.get_mut(&sort_key) {
                    ptrs.retain(|p| *p != record_ptr);
                    if ptrs.is_empty() {
                        btree.remove(&sort_key);
                    }
                }
                if btree.is_empty() {
                    self.index.remove(&field);
                }
            }
        }
    }

    /// 删除指定 region 的所有记录
    pub fn remove_region(&mut self, region_id: u16) {
        for btree in self.index.values_mut() {
            for ptrs in btree.values_mut() {
                ptrs.retain(|ptr| (*ptr >> 48) as u16 != region_id);
            }
            btree.retain(|_, ptrs| !ptrs.is_empty());
        }
        // 与 remove_ptr 一致：键被全部清空的字段也需从 index 移除，
        // 否则 has_field/fields 会报告已无数据的过期字段（铁律 9：一致性修复）。
        self.index.retain(|_, btree| !btree.is_empty());
        // 反向索引同步清理（region 高位提取与正排同规则）
        self.reverse
            .retain(|ptr, _| (*ptr >> 48) as u16 != region_id);
    }

    // has_field / fields / total_entries 由宏统一生成（铁律 22：消除 equality/range 重复）
    crate::impl_secondary_index_meta_methods!();
}

impl Default for RangeIndex {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod range_index_tests {
    use super::*;

    fn seeded() -> RangeIndex {
        let mut idx = RangeIndex::new();
        // score 字段：ptr 100→10.0, 101→20.0, 102→30.0, 103→20.0（同值双 ptr）
        for (ptr, sk) in [(100u64, 10.0f64), (101, 20.0), (102, 30.0), (103, 20.0)] {
            idx.insert("score", sk, ptr);
        }
        idx
    }

    fn sorted(mut v: Vec<RecordPtr>) -> Vec<RecordPtr> {
        v.sort_unstable();
        v
    }

    #[test]
    fn ordered_float_nan_semantics() {
        let nan = OrderedFloat(f64::NAN);
        let one = OrderedFloat(1.0);
        assert!(nan < one, "NaN 视为最小");
        assert!(one > nan);
        assert_eq!(nan, OrderedFloat(f64::NAN), "NaN == NaN（包装语义）");
        assert!(OrderedFloat(2.0) > OrderedFloat(1.0));
    }

    #[test]
    fn range_lookup_inclusive_bounds() {
        let idx = seeded();
        assert_eq!(sorted(idx.lookup_range("score", 10.0, 20.0)), vec![100, 101, 103]);
        assert_eq!(sorted(idx.lookup_range("score", 15.0, 25.0)), vec![101, 103]);
        assert!(idx.lookup_range("score", 40.0, 50.0).is_empty());
    }

    #[test]
    fn range_lookup_invalid_and_unknown_field() {
        let idx = seeded();
        // Guard：low > high 返回空不 panic
        assert!(idx.lookup_range("score", 30.0, 10.0).is_empty());
        assert!(idx.lookup_range("no_field", 0.0, 9.0).is_empty());
    }

    #[test]
    fn gt_gte_lt_lte_semantics() {
        let idx = seeded();
        // > 20：排除 20 本身与以下
        assert_eq!(sorted(idx.lookup_gt("score", 20.0)), vec![102]);
        // >= 20
        assert_eq!(sorted(idx.lookup_gte("score", 20.0)), vec![101, 102, 103]);
        // < 20
        assert_eq!(sorted(idx.lookup_lt("score", 20.0)), vec![100]);
        // <= 20
        assert_eq!(sorted(idx.lookup_lte("score", 20.0)), vec![100, 101, 103]);
        // 未知字段各操作空
        for r in [
            idx.lookup_gt("ghost", 0.0),
            idx.lookup_gte("ghost", 0.0),
            idx.lookup_lt("ghost", 0.0),
            idx.lookup_lte("ghost", 0.0),
        ] {
            assert!(r.is_empty());
        }
    }

    #[test]
    fn remove_ptr_clears_all_fields() {
        let mut idx = seeded();
        // 同 ptr 双字段：score + temp
        idx.insert("temp", 99.0, 100);
        idx.remove_ptr(100);
        assert!(idx.lookup_range("score", 0.0, 1000.0).iter().all(|&p| p != 100));
        assert!(idx.lookup_range("temp", 0.0, 1000.0).is_empty(), "反向索引连带清理");
        // 其余 ptr 不受影响
        assert_eq!(sorted(idx.lookup_range("score", 0.0, 1000.0)), vec![101, 102, 103]);
    }
}
