/// 全局二级索引 — v0.4 三层过滤之第三层
///
/// 跨 Region 的等值 + 范围查询加速：
/// - HashMap 索引：等值查询 O(1)
/// - BTreeMap 索引：范围查询 O(log n + k)
///
/// 设计要点：
/// - 每个 Sealed Region 封印时增量构建
/// - record_ptr 编码 (region_id, offset)，支持零拷贝定位
/// - 纯 Rust，无外部依赖
use std::collections::{BTreeMap, HashMap};

/// 64 位记录指针，编码 region_id (高 16 位) + offset (低 48 位)
pub type RecordPtr = u64;

/// 等值索引: field_name → value → [record_ptr, ...]
/// 适用于 `{"status": "active"}` 这类精确匹配查询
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

    /// 等值查询: field = value → 匹配的 record_ptr 列表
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

    /// 删除指定 region 的所有记录（GC 时使用）
    pub fn remove_region(&mut self, region_id: u16) {
        for field_map in self.index.values_mut() {
            for ptrs in field_map.values_mut() {
                ptrs.retain(|ptr| (*ptr >> 48) as u16 != region_id);
            }
            // 清理空条目
            field_map.retain(|_, ptrs| !ptrs.is_empty());
        }
    }

    /// 条目总数（所有字段、所有值的 record_ptr 总数）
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

/// 范围索引: field_name → BTreeMap<sortable_value, [record_ptr, ...]>
/// 适用于 `{"age": {"$gte": 18, "$lte": 65}}` 这类范围查询
///
/// 值以 f64 排序键存储，支持数值字段的范围查询。
#[derive(Debug, Clone)]
pub struct RangeIndex {
    /// field_name → BTreeMap<sort_key, record_ptrs>
    index: HashMap<String, BTreeMap<OrderedFloat, Vec<RecordPtr>>>,
}

/// 可排序的 f64 包装（NaN 视为最小值）
#[derive(Debug, Clone, Copy)]
pub struct OrderedFloat(pub f64);

impl PartialEq for OrderedFloat {
    fn eq(&self, other: &Self) -> bool {
        match (self.0.is_nan(), other.0.is_nan()) {
            (true, true) => true,   // NaN == NaN
            (true, false) => false, // NaN != normal
            (false, true) => false, // normal != NaN
            _ => self.0 == other.0, // IEEE 754 comparison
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
            (true, false) => std::cmp::Ordering::Less, // NaN < any normal
            (false, true) => std::cmp::Ordering::Greater,
            _ => self.0.partial_cmp(&other.0).unwrap_or(std::cmp::Ordering::Equal),
        }
    }
}

impl RangeIndex {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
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
    }

    /// 范围查询: field ∈ [low, high] → 匹配的 record_ptr 列表
    pub fn lookup_range(&self, field: &str, low: f64, high: f64) -> Vec<RecordPtr> {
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
        // BTreeMap 的 range 是闭区间，需要排除等于的情况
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

    /// 检查某字段是否有索引
    pub fn has_field(&self, field: &str) -> bool {
        self.index.contains_key(field)
    }

    /// 所有已索引字段名
    pub fn fields(&self) -> Vec<&str> {
        self.index.keys().map(|s| s.as_str()).collect()
    }

    /// 删除指定 region 的所有记录（GC 时使用）
    pub fn remove_region(&mut self, region_id: u16) {
        for btree in self.index.values_mut() {
            for ptrs in btree.values_mut() {
                ptrs.retain(|ptr| (*ptr >> 48) as u16 != region_id);
            }
            // 清理空条目
            btree.retain(|_, ptrs| !ptrs.is_empty());
        }
    }

    /// 条目总数
    pub fn total_entries(&self) -> usize {
        self.index
            .values()
            .map(|btree| btree.values().map(|v| v.len()).sum::<usize>())
            .sum()
    }
}

impl Default for RangeIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// 全局二级索引：组合等值索引 + 范围索引
///
/// 查询路由：
/// - 等值条件 → EqualityIndex O(1)
/// - 范围条件 → RangeIndex O(log n + k)
/// - 两者交集 → 最终结果
#[derive(Debug, Clone)]
pub struct GlobalSecondaryIndex {
    /// 等值索引（字符串 + 数值精确匹配）
    pub equality: EqualityIndex,
    /// 范围索引（数值范围查询）
    pub range: RangeIndex,
}

impl GlobalSecondaryIndex {
    pub fn new() -> Self {
        Self {
            equality: EqualityIndex::new(),
            range: RangeIndex::new(),
        }
    }

    /// 从 Seal Region 的记录批量构建索引
    /// `records`: [(field_name, value_as_string, numeric_value_opt, record_ptr), ...]
    pub fn build_from_records(
        &mut self,
        records: impl IntoIterator<Item = (String, String, Option<f64>, RecordPtr)>,
    ) {
        for (field, str_val, num_val, ptr) in records {
            // 等值索引：所有字段都加入
            self.equality.insert(&field, &str_val, ptr);

            // 范围索引：只有数值字段加入
            if let Some(n) = num_val {
                self.range.insert(&field, n, ptr);
            }
        }
    }

    /// 删除指定 region 的所有索引条目（GC 时使用）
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
        // 每条 entry ≈ 8 bytes (RecordPtr) + key overhead
        self.total_entries() * (8 + 32) // 粗估
    }
}

impl Default for GlobalSecondaryIndex {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
        ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
    }

    // ── EqualityIndex 测试 ──────────────────────────────────────────

    #[test]
    fn test_equality_index_basic() {
        let mut idx = EqualityIndex::new();
        idx.insert("status", "active", make_ptr(0, 100));
        idx.insert("status", "active", make_ptr(0, 200));
        idx.insert("status", "inactive", make_ptr(0, 300));
        idx.insert("category", "electronics", make_ptr(0, 100));

        let active_ptrs = idx.lookup("status", "active");
        assert_eq!(active_ptrs.len(), 2);
        assert_eq!(active_ptrs[0], make_ptr(0, 100));
        assert_eq!(active_ptrs[1], make_ptr(0, 200));

        let inactive_ptrs = idx.lookup("status", "inactive");
        assert_eq!(inactive_ptrs.len(), 1);

        let missing = idx.lookup("status", "banned");
        assert!(missing.is_empty());
    }

    #[test]
    fn test_equality_index_cross_region() {
        let mut idx = EqualityIndex::new();
        idx.insert("status", "active", make_ptr(0, 100));
        idx.insert("status", "active", make_ptr(1, 50));
        idx.insert("status", "active", make_ptr(2, 200));

        let active_ptrs = idx.lookup("status", "active");
        assert_eq!(active_ptrs.len(), 3);

        // 验证来自不同 region
        let rids: Vec<u16> = active_ptrs.iter().map(|p| (*p >> 48) as u16).collect();
        assert!(rids.contains(&0));
        assert!(rids.contains(&1));
        assert!(rids.contains(&2));
    }

    #[test]
    fn test_equality_index_remove_region() {
        let mut idx = EqualityIndex::new();
        idx.insert("status", "active", make_ptr(0, 100));
        idx.insert("status", "active", make_ptr(1, 50));
        idx.insert("status", "inactive", make_ptr(0, 200));

        idx.remove_region(0);

        let active = idx.lookup("status", "active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0], make_ptr(1, 50));

        // region 0 的 inactive 也被删除
        let inactive = idx.lookup("status", "inactive");
        assert!(inactive.is_empty());
    }

    #[test]
    fn test_equality_index_has_field() {
        let mut idx = EqualityIndex::new();
        idx.insert("name", "alice", make_ptr(0, 0));

        assert!(idx.has_field("name"));
        assert!(!idx.has_field("age"));
    }

    #[test]
    fn test_equality_index_fields() {
        let mut idx = EqualityIndex::new();
        idx.insert("a", "1", make_ptr(0, 0));
        idx.insert("b", "2", make_ptr(0, 1));
        idx.insert("c", "3", make_ptr(0, 2));

        let fields = idx.fields();
        assert_eq!(fields.len(), 3);
    }

    #[test]
    fn test_equality_index_total_entries() {
        let mut idx = EqualityIndex::new();
        idx.insert("status", "active", make_ptr(0, 0));
        idx.insert("status", "active", make_ptr(0, 1));
        idx.insert("status", "inactive", make_ptr(0, 2));
        idx.insert("category", "books", make_ptr(0, 0));

        assert_eq!(idx.total_entries(), 4);
    }

    // ── RangeIndex 测试 ─────────────────────────────────────────────

    #[test]
    fn test_range_index_basic() {
        let mut idx = RangeIndex::new();
        idx.insert("age", 25.0, make_ptr(0, 0));
        idx.insert("age", 30.0, make_ptr(0, 1));
        idx.insert("age", 35.0, make_ptr(0, 2));
        idx.insert("age", 40.0, make_ptr(0, 3));

        // age ∈ [28, 36] → 30, 35
        let result = idx.lookup_range("age", 28.0, 36.0);
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_range_index_gt() {
        let mut idx = RangeIndex::new();
        idx.insert("score", 80.0, make_ptr(0, 0));
        idx.insert("score", 90.0, make_ptr(0, 1));
        idx.insert("score", 95.0, make_ptr(0, 2));

        let result = idx.lookup_gt("score", 85.0);
        assert_eq!(result.len(), 2); // 90, 95
    }

    #[test]
    fn test_range_index_gte() {
        let mut idx = RangeIndex::new();
        idx.insert("score", 80.0, make_ptr(0, 0));
        idx.insert("score", 90.0, make_ptr(0, 1));

        let result = idx.lookup_gte("score", 90.0);
        assert_eq!(result.len(), 1); // 90
    }

    #[test]
    fn test_range_index_lt() {
        let mut idx = RangeIndex::new();
        idx.insert("price", 10.0, make_ptr(0, 0));
        idx.insert("price", 20.0, make_ptr(0, 1));
        idx.insert("price", 30.0, make_ptr(0, 2));

        let result = idx.lookup_lt("price", 25.0);
        assert_eq!(result.len(), 2); // 10, 20
    }

    #[test]
    fn test_range_index_lte() {
        let mut idx = RangeIndex::new();
        idx.insert("price", 10.0, make_ptr(0, 0));
        idx.insert("price", 20.0, make_ptr(0, 1));

        let result = idx.lookup_lte("price", 20.0);
        assert_eq!(result.len(), 2); // 10, 20
    }

    #[test]
    fn test_range_index_cross_region() {
        let mut idx = RangeIndex::new();
        idx.insert("age", 25.0, make_ptr(0, 100));
        idx.insert("age", 30.0, make_ptr(1, 50));
        idx.insert("age", 35.0, make_ptr(2, 200));

        let result = idx.lookup_range("age", 20.0, 40.0);
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn test_range_index_remove_region() {
        let mut idx = RangeIndex::new();
        idx.insert("age", 25.0, make_ptr(0, 100));
        idx.insert("age", 30.0, make_ptr(1, 50));
        idx.insert("age", 35.0, make_ptr(0, 200));

        idx.remove_region(0);

        let result = idx.lookup_range("age", 0.0, 100.0);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], make_ptr(1, 50));
    }

    #[test]
    fn test_range_index_no_field() {
        let idx = RangeIndex::new();
        let result = idx.lookup_range("nonexistent", 0.0, 100.0);
        assert!(result.is_empty());
    }

    // ── OrderedFloat 测试 ───────────────────────────────────────────

    #[test]
    fn test_ordered_float_ordering() {
        let a = OrderedFloat(1.0);
        let b = OrderedFloat(2.0);
        let c = OrderedFloat(1.0);

        assert!(a < b);
        assert!(a == c);
        assert!(b > a);
    }

    #[test]
    fn test_ordered_float_nan() {
        let a = OrderedFloat(f64::NAN);
        let b = OrderedFloat(1.0);
        let c = OrderedFloat(f64::NAN);
        // NaN == NaN（自反性）
        assert_eq!(a, c);
        // NaN != normal（IEEE 754 语义）
        assert_ne!(a, b);
        // NaN < normal（NaN 排在最前面）
        assert!(a < b);
        assert!(b > a);
    }

    // ── GlobalSecondaryIndex 测试 ───────────────────────────────────

    #[test]
    fn test_global_index_build_and_query() {
        let mut gsi = GlobalSecondaryIndex::new();

        let records = vec![
            ("status".into(), "active".into(), None, make_ptr(0, 0)),
            ("status".into(), "active".into(), None, make_ptr(0, 1)),
            ("status".into(), "inactive".into(), None, make_ptr(0, 2)),
            ("age".into(), "25".into(), Some(25.0), make_ptr(0, 0)),
            ("age".into(), "30".into(), Some(30.0), make_ptr(0, 1)),
            ("age".into(), "35".into(), Some(35.0), make_ptr(0, 2)),
        ];

        gsi.build_from_records(records);

        // 等值查询
        let active = gsi.equality.lookup("status", "active");
        assert_eq!(active.len(), 2);

        // 范围查询
        let age_range = gsi.range.lookup_range("age", 28.0, 32.0);
        assert_eq!(age_range.len(), 1); // 30
    }

    #[test]
    fn test_global_index_remove_region() {
        let mut gsi = GlobalSecondaryIndex::new();

        gsi.build_from_records(vec![
            ("status".into(), "active".into(), None, make_ptr(0, 0)),
            ("status".into(), "active".into(), None, make_ptr(1, 0)),
            ("age".into(), "25".into(), Some(25.0), make_ptr(0, 0)),
            ("age".into(), "30".into(), Some(30.0), make_ptr(1, 0)),
        ]);

        gsi.remove_region(0);

        let active = gsi.equality.lookup("status", "active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0], make_ptr(1, 0));

        let age_range = gsi.range.lookup_range("age", 0.0, 100.0);
        assert_eq!(age_range.len(), 1);
        assert_eq!(age_range[0], make_ptr(1, 0));
    }

    #[test]
    fn test_global_index_memory_usage() {
        let mut gsi = GlobalSecondaryIndex::new();
        for i in 0..100 {
            gsi.build_from_records(vec![(
                "field".into(),
                format!("val_{}", i),
                Some(i as f64),
                make_ptr(0, i),
            )]);
        }
        let usage = gsi.memory_usage();
        assert!(usage > 0);
        // 100 entries * (8 + 32) = 4000 bytes (粗估)
        assert!(usage >= 4000);
    }

    #[test]
    fn test_global_index_default() {
        let gsi = GlobalSecondaryIndex::new();
        assert_eq!(gsi.total_entries(), 0);
        assert_eq!(gsi.memory_usage(), 0);
    }
}
