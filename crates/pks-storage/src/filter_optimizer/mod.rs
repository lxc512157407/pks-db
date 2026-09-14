//! Filter Optimizer — 四级自适应过滤管线
//!
//! 设计创意：
//!   1. 四级瀑布式过滤 (Cascade Filtering)：
//!      L1 Aeris(范围预测) → L2 ZoneMap(min/max) → L3 Bloom(等值) → L4 Scalar(精确)
//!      每一级都可能跳过大量不满足条件的块，越早剪枝越好
//!   2. 自适应策略选择 (Adaptive Strategy)：
//!      分析查询条件类型，自动选择最优过滤级组合
//!      - 纯范围查询 → Aeris + ZoneMap
//!      - 纯等值查询 → Bloom + ZoneMap
//!      - 混合查询 → 四级全开
//!   3. 选择性估计 (Selectivity Estimation)：
//!      基于历史查询统计估计每条条件的选择性
//!      选择性低的条件优先执行（尽早剪枝）
//!   4. 过滤统计反馈 (Filter Stats Feedback)：
//!      记录每级过滤的通过率，用于自适应调整策略
//!
//! 与现有模块的关系：
//!   - aeris_filter.rs: AerisFilter 范围预测
//!   - bloom.rs: FieldBloomFilters 等值过滤
//!   - columnar_store/zone_map.rs: ZoneMap 列级统计
//!   - pax_backend/pax_blocks.rs: PaxBlock 块级扫描
//!
//! DSQP 集成:
//!   {"operation": "select", "table": "users", "filters": {"users": {"age": {"$gt": 25}, "name": "Alice"}}}
//!   → FilterOptimizer 自动选择 Aeris(age>25) → ZoneMap(age) → Bloom(name=Alice) 管线

mod conditions;
mod context;
pub mod optimizer;
mod region_bridge;
mod scalar;
mod stats;

// 重导出所有公共类型，保持对外 API 不变
pub use conditions::{FilterCondition, FilterGroup};
pub use context::{BlockFilterMeta, TableFilterContext};
pub use optimizer::FilterOptimizer;
pub use region_bridge::build_filter_context;
pub use scalar::{evaluate_condition, filter_rows};
pub use stats::{
    FilterStats, FilterStrategy, estimate_selectivity, order_by_selectivity, select_strategy,
};
#[cfg(test)]
mod stats_tests;
#[cfg(test)]
mod scalar_tests;
