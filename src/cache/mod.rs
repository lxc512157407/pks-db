/// 查询结果缓存 v2 - 基于 moka TinyLFU
///
/// v0.5 新增: 查询计划缓存（Plan Cache）— 模式指纹 + JOIN 路径缓存
/// OPT-7 新增: Prepared Filter Plan Cache — 过滤条件预编译缓存
///
/// S-3 修复：所有缓存实例化到 CacheManager，支持多实例隔离
pub mod filter_plan;
pub mod fingerprint;
pub mod plan_cache;
pub mod result_cache;
pub mod ttl_bridge;

use std::sync::Arc;

/// 缓存统计信息
#[derive(Debug, Clone)]
pub struct CacheStats {
    pub entries: usize,
    pub total_hits: u64,
}

/// 缓存管理器 - 实例级缓存，支持多实例隔离
///
/// 将 QUERY_CACHE、PLAN_CACHE、FILTER_PLAN_CACHE、TABLE_FP_MAPPING、PATTERN_TRACKER
/// 从全局静态改为实例级，解决 S-3 多实例数据污染问题。
pub struct CacheManager {
    /// 结果缓存
    result_cache: result_cache::ResultCache,
    /// 查询计划缓存
    plan_cache: plan_cache::PlanCache<plan_cache::CachedQueryPlan>,
    /// 过滤计划缓存
    filter_plan_cache: plan_cache::PlanCache<filter_plan::FilterPlan>,
}

impl CacheManager {
    /// 创建新的缓存管理器
    ///
    /// - `result_ttl`: 结果缓存 TTL（秒），默认 60
    /// - `plan_capacity`: 查询计划缓存容量，默认 512
    /// - `filter_capacity`: 过滤计划缓存容量，默认 1000
    pub fn new(result_ttl_secs: u64, plan_capacity: usize, filter_capacity: usize) -> Self {
        Self {
            result_cache: result_cache::ResultCache::new(result_ttl_secs),
            plan_cache: plan_cache::PlanCache::new(plan_capacity),
            filter_plan_cache: plan_cache::PlanCache::new(filter_capacity),
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(60, 512, 1000)
    }

    // ==================== 结果缓存操作 ====================

    /// 获取缓存的查询结果
    pub fn get_result(&self, fp: &str) -> Option<Arc<crate::protocol::DsqpResponse>> {
        self.result_cache.get(fp)
    }

    /// 存入查询结果缓存
    pub fn put_result(
        &self,
        fp: String,
        response: crate::protocol::DsqpResponse,
        table_key: &str,
    ) -> Arc<crate::protocol::DsqpResponse> {
        self.result_cache.put(fp, response, table_key)
    }

    /// 使指定表的所有查询缓存失效
    pub fn invalidate_table(&self, table: &str) {
        self.result_cache.invalidate_table(table);
    }

    /// 清空所有查询缓存
    pub fn clear_results(&self) {
        self.result_cache.clear();
    }

    /// 查询结果缓存统计
    pub fn result_stats(&self) -> CacheStats {
        self.result_cache.stats()
    }

    // ==================== 查询计划缓存操作 ====================

    /// 获取缓存的查询计划
    pub fn get_plan(&self, pattern_fp: &str) -> Option<plan_cache::CachedQueryPlan> {
        self.plan_cache.get_plan(pattern_fp)
    }

    /// 存入查询计划缓存
    pub fn put_plan(&self, pattern_fp: String, plan: plan_cache::CachedQueryPlan) {
        self.plan_cache.insert_plan(pattern_fp, plan);
    }

    /// 清空查询计划缓存
    pub fn clear_plans(&self) {
        self.plan_cache.clear();
    }

    // ==================== 过滤计划缓存操作 ====================

    /// 预编译过滤条件，返回 filter_id
    pub fn prepare_filter(&self, filters: &std::collections::HashMap<String, serde_json::Value>) -> String {
        filter_plan::prepare_filter_with_cache(&self.filter_plan_cache, filters)
    }

    /// 获取已编译的过滤计划
    pub fn get_filter_plan(&self, filter_id: &str) -> Option<filter_plan::FilterPlan> {
        self.filter_plan_cache.get_plan(filter_id)
    }

    /// 清空过滤计划缓存
    pub fn clear_filter_plans(&self) {
        self.filter_plan_cache.clear();
    }

    // ==================== 联动失效 ====================

    /// DDL 操作后联动失效所有缓存
    pub fn invalidate_on_ddl(&self, table: &str) {
        self.invalidate_table(table);
        self.clear_plans();
        self.clear_filter_plans();
    }

    /// 清空所有缓存
    pub fn clear_all(&self) {
        self.clear_results();
        self.clear_plans();
        self.clear_filter_plans();
    }
}

impl Default for CacheManager {
    fn default() -> Self {
        Self::with_defaults()
    }
}

// ========================================================================
// 重新导出 — 保持公共 API 兼容
// ========================================================================

pub use filter_plan::{FilterOp, FilterPlan};
pub use fingerprint::{fingerprint, pattern_fingerprint};
// F6: PlanCache 是泛型类型（PlanCache<T>），仍被 DsqpExecutor.plan_cache、
// planner 等多处用作实例级计划缓存容器。实例化只迁移「全局缓存单例」到 CacheManager，
// PlanCache 类型本身的 re-export 必须保留。
pub use plan_cache::{CachedQueryPlan, PlanCache};
// S-3 修复：TTL 现在是实例方法，不再通过 cache 模块导出全局函数
// pub use ttl_bridge::{has_ttl, is_expired, register_ttl}; // 已废弃
