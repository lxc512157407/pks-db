use crate::storage::bloom::FieldBloomFilters;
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
