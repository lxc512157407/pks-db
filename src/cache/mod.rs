/// 查询结果缓存 v2 - 基于 moka TinyLFU
///
/// v0.5 新增: 查询计划缓存（Plan Cache）— 模式指纹 + JOIN 路径缓存
/// OPT-7 新增: Prepared Filter Plan Cache — 过滤条件预编译缓存
pub mod filter_plan;
pub mod fingerprint;
pub mod plan_cache;
pub mod result_cache;
pub mod row_cache;
pub mod ttl_bridge;

/// 缓存统计信息
#[derive(Debug, Clone)]
pub struct CacheStats {
    pub entries: usize,
    pub total_hits: u64,
}

// ========================================================================
// 重新导出 — 保持 crate::cache::xxx 的公共 API 不变
// ========================================================================

pub use filter_plan::{
    clear_filter_plan_cache, get_filter_plan, prepare_filter, FilterOp, FilterPlan,
};
pub use fingerprint::{fingerprint, pattern_fingerprint};
pub use plan_cache::{get_plan, put_plan, CachedQueryPlan, PlanCache};
pub use result_cache::{clear, get, invalidate_table, put, record_table_fp, stats};
pub use row_cache::{
    clear_row_cache, get_row, invalidate_row, invalidate_table_rows, put_row, row_cache_stats,
};
pub use ttl_bridge::{has_ttl, is_expired, register_ttl};
