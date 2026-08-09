//! Region 分区管理器 (PKS-DB v0.5)。
//!
//! 设计原则：
//! - Region = 命名空间日志的逻辑分区
//! - Active Region: 可变，接受写入
//! - Sealed Region: 不可变，已优化（Zone Map + Field Index + Dead Map）
//! - Stripe = Region 内的子单元，Zone Map 粒度
//! - 封印时优化：索引构建在封印时进行，不在写入期间
//!
//! 性能特征：
//! - 写入路径：O(1) 追加，与 emdb 相同（零开销）
//! - 封印：O(Region_size) 一次性扫描
//! - 查询：Zone Map 裁剪（跳过 60-90% 条带）+ Field Index（位图交集）
//! - GC：Stripe 级粒度，仅重写高死亡率的条带

mod manager;
mod types;
mod zone_map;

#[cfg(test)]
mod tests;

pub use manager::RegionManager;
pub use types::{
    DEFAULT_REGION_CAPACITY, DEFAULT_STRIPE_SIZE, GC_DEAD_RATIO_THRESHOLD, RegionMeta, RegionState,
    StripeStats,
};
pub use zone_map::ZoneMapCondition;
