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

#[cfg(test)]
#[path = "secondary_index_tests.rs"]
mod secondary_index_tests;
