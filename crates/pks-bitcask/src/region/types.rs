use crate::bloom::FieldBloomFilters;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

// ========================================================================
// 常量
// ========================================================================

/// 触发封印前每个 Region 的默认最大记录数。
pub const DEFAULT_REGION_CAPACITY: u32 = 65_536;

/// 每条 Stripe 的默认记录数（Zone Map 粒度）。
pub const DEFAULT_STRIPE_SIZE: u32 = 64;

/// 死亡率阈值，超过此值的 Stripe/Region 需要 GC。
pub const GC_DEAD_RATIO_THRESHOLD: f64 = 0.5;

// ========================================================================
// Region 状态机
// ========================================================================

/// Region 的生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionState {
    /// 正在接受写入。
    Active,
    /// 日志已关闭写入；后台优化器正在构建索引。
    Sealing,
    /// 完全封印：不可变，索引已构建，可用于优化查询。
    Sealed,
}

// ========================================================================
// Stripe 统计（在封印时构建）
// ========================================================================

/// 已封印 Region 中单条 Stripe 的统计信息。
/// 用于 Zone Map 裁剪：如果查询条件落在 [min, max] 之外，跳过此 Stripe。
#[derive(Clone, Serialize, Deserialize)]
pub struct StripeStats {
    /// Region 内的 Stripe 索引。
    pub stripe_id: u32,
    /// 此条带中的记录数。
    pub record_count: u32,
    /// 每字段最小值（仅 zone_map: true 的字段）。
    pub field_min: HashMap<String, serde_json::Value>,
    /// 每字段最大值（仅 zone_map: true 的字段）。
    pub field_max: HashMap<String, serde_json::Value>,
    /// 每字段 null 计数。
    pub field_null_count: HashMap<String, u32>,
}

impl fmt::Debug for StripeStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StripeStats")
            .field("stripe_id", &self.stripe_id)
            .field("record_count", &self.record_count)
            .field("field_min_count", &self.field_min.len())
            .field("field_max_count", &self.field_max.len())
            .field("field_null_count", &self.field_null_count.len())
            .finish()
    }
}

// ========================================================================
// Region 元数据
// ========================================================================

/// 单个 Region 的元数据。
#[derive(Clone, Serialize, Deserialize)]
pub struct RegionMeta {
    /// Region ID（在命名空间内单调递增）。
    pub region_id: u32,
    /// 当前状态。
    pub state: RegionState,
    /// 已写入此 Region 的记录数。
    pub record_count: u32,
    /// 容量限制（达到时触发封印）。
    pub capacity: u32,
    /// Stripe 大小（Zone Map 每条带的记录数）。
    pub stripe_size: u32,
    /// Stripe 统计（在封印时构建，Active region 为空）。
    pub stripe_stats: Vec<StripeStats>,
    /// 死亡（被覆盖/删除）记录数。
    pub dead_count: u32,
    /// 平均值大小（字节）。用于在封印时决定 KV 分离。
    pub avg_value_size: u64,
    /// 已写入的总字节数。
    pub total_bytes: u64,
    /// 每字段布隆过滤器（在封印时构建，v0.4）。
    #[serde(default)]
    pub bloom_filters: FieldBloomFilters,
}

impl fmt::Debug for RegionMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionMeta")
            .field("region_id", &self.region_id)
            .field("state", &self.state)
            .field("record_count", &self.record_count)
            .field("capacity", &self.capacity)
            .field("stripe_size", &self.stripe_size)
            .field("stripe_stats_count", &self.stripe_stats.len())
            .field("dead_count", &self.dead_count)
            .field("avg_value_size", &self.avg_value_size)
            .field("total_bytes", &self.total_bytes)
            .field("bloom_filter_fields", &self.bloom_filters.fields().len())
            .finish()
    }
}

impl RegionMeta {
    pub fn new(region_id: u32) -> Self {
        Self::with_capacity(region_id, DEFAULT_REGION_CAPACITY, DEFAULT_STRIPE_SIZE)
    }

    pub fn with_capacity(region_id: u32, capacity: u32, stripe_size: u32) -> Self {
        Self {
            region_id,
            state: RegionState::Active,
            record_count: 0,
            capacity,
            stripe_size: stripe_size.max(1),
            stripe_stats: Vec::new(),
            dead_count: 0,
            avg_value_size: 0,
            total_bytes: 0,
            bloom_filters: FieldBloomFilters::default(),
        }
    }

    /// 检查此 Region 是否应被封印。
    pub fn should_seal(&self) -> bool {
        self.state == RegionState::Active && self.record_count >= self.capacity
    }

    /// GC 决策用的死亡率。
    pub fn dead_ratio(&self) -> f64 {
        if self.record_count == 0 {
            return 0.0;
        }
        self.dead_count as f64 / self.record_count as f64
    }

    /// 此 Region 是否需要 GC（Stripe 级或完全重写）。
    /// 审计 AUDIT-2026-08-10-BATCH4-2.3：needs_gc 阈值触发频繁 GC
    /// 状态：⚠️ 已确认（性能调优，非阻塞）
    /// 原因：`dead_ratio() > GC_DEAD_RATIO_THRESHOLD` 是静态阈值。
    ///       刚超过阈值的 Region 在每个 GC 循环都会被选中压缩。
    /// 修复方向：生产环境可通过调整 `gc_dead_ratio_threshold` 配置缓解；
    ///       如需更强保护，可增加 per-Region 冷却期（如 2× interval）。
    pub fn needs_gc(&self) -> bool {
        self.state == RegionState::Sealed && self.dead_ratio() > GC_DEAD_RATIO_THRESHOLD
    }

    /// 记录一次写入。返回是否应触发封印。
    pub fn record_write(&mut self, value_size: u64) -> bool {
        self.record_count = self.record_count.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(value_size);
        self.avg_value_size = self.total_bytes / self.record_count.max(1) as u64;
        self.should_seal()
    }

    /// 记录一个死亡条目（键在更新的 Region 中被覆盖）。
    pub fn record_dead(&mut self) {
        self.dead_count = self.dead_count.saturating_add(1);
    }

    /// 获取给定记录索引对应的 Stripe ID。
    pub fn stripe_for_record(&self, record_idx: u32) -> u32 {
        record_idx / self.stripe_size
    }
}

// ========================================================================
// bitcask::RegionMeta → region::RegionMeta 转换（下一代架构 Breaking Change）
// ========================================================================

impl From<crate::bitcask::region::RegionMeta> for RegionMeta {
    fn from(meta: crate::bitcask::region::RegionMeta) -> Self {
        use crate::bitcask::region::RegionState as BitcaskState;

        // 合并所有 namespace 的 ZoneMap，取全局 min/max
        let mut field_ranges: HashMap<String, (Option<f64>, Option<f64>)> = HashMap::new();
        for (_ns_id, field_zone) in meta.field_zones_by_ns {
            for (field, range) in field_zone.fields {
                match field_ranges.entry(field) {
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert((range.min, range.max));
                    }
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        let (mut cur_min, mut cur_max) = *e.get();
                        if range
                            .min
                            .is_some_and(|new_min| cur_min.is_none_or(|cur| new_min < cur))
                        {
                            cur_min = range.min;
                        }
                        if range
                            .max
                            .is_some_and(|new_max| cur_max.is_none_or(|cur| new_max > cur))
                        {
                            cur_max = range.max;
                        }
                        e.insert((cur_min, cur_max));
                    }
                }
            }
        }

        let mut field_min = HashMap::new();
        let mut field_max = HashMap::new();
        for (field, (min, max)) in field_ranges {
            field_min.insert(
                field.clone(),
                min.map(|v| {
                    serde_json::Value::Number(
                        serde_json::Number::from_f64(v)
                            .unwrap_or_else(|| serde_json::Number::from(0)),
                    )
                })
                .unwrap_or(serde_json::Value::Null),
            );
            field_max.insert(
                field,
                max.map(|v| {
                    serde_json::Value::Number(
                        serde_json::Number::from_f64(v)
                            .unwrap_or_else(|| serde_json::Number::from(0)),
                    )
                })
                .unwrap_or(serde_json::Value::Null),
            );
        }

        let record_count = meta.record_count as u32;
        Self {
            region_id: meta.id as u32,
            state: match meta.state {
                BitcaskState::Open => RegionState::Active,
                BitcaskState::Sealed => RegionState::Sealed,
            },
            record_count,
            capacity: 0,
            stripe_size: 0,
            stripe_stats: vec![StripeStats {
                stripe_id: 0,
                record_count,
                field_min,
                field_max,
                field_null_count: HashMap::new(),
            }],
            dead_count: 0,
            avg_value_size: 0,
            total_bytes: meta.file_size,
            bloom_filters: FieldBloomFilters::default(),
        }
    }
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    /// should_seal：达到 capacity 触发封印，Sealed 状态不再触发
    #[test]
    fn should_seal_at_capacity() {
        let mut meta = RegionMeta::with_capacity(1, 3, 2);
        assert!(!meta.record_write(10));
        assert!(!meta.record_write(20));
        assert!(meta.record_write(30), "第 3 行达到 capacity 应封印");
        assert!(meta.should_seal());
        // 已封印后再写不再报 should_seal
        meta.state = RegionState::Sealed;
        assert!(!meta.should_seal());
    }

    /// dead_ratio 与 needs_gc：Sealed + 死亡率超阈值才触发
    #[test]
    fn dead_ratio_and_gc() {
        let mut meta = RegionMeta::with_capacity(2, 100, 4);
        assert_eq!(meta.dead_ratio(), 0.0, "空 region 死亡率 0");
        for _ in 0..10 {
            meta.record_write(8);
        }
        for _ in 0..6 {
            meta.record_dead();
        }
        assert!((meta.dead_ratio() - 0.6).abs() < 1e-9);
        // Active 状态不触发 GC
        assert!(!meta.needs_gc());
        meta.state = RegionState::Sealed;
        assert!(meta.needs_gc(), "Sealed + 死亡率 0.6 > 阈值 0.5 应触发 GC");
    }

    /// stripe_for_record：按 stripe_size 分桶
    #[test]
    fn stripe_for_record_buckets() {
        let meta = RegionMeta::with_capacity(3, 100, 4);
        assert_eq!(meta.stripe_for_record(0), 0);
        assert_eq!(meta.stripe_for_record(3), 0);
        assert_eq!(meta.stripe_for_record(4), 1);
        assert_eq!(meta.stripe_for_record(8), 2);
    }

    /// avg_value_size 与 total_bytes 累计
    #[test]
    fn write_stats_accumulate() {
        let mut meta = RegionMeta::with_capacity(4, 100, 4);
        meta.record_write(10);
        meta.record_write(30);
        assert_eq!(meta.total_bytes, 40);
        assert_eq!(meta.avg_value_size, 20);
        assert_eq!(meta.record_count, 2);
    }
}
