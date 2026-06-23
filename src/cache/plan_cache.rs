/// Plan Cache - v0.5 查询计划缓存（模式指纹 + JOIN 路径缓存）
use moka::sync::Cache;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// 缓存的查询计划 — 存储已解析的 JOIN 路径和元数据
#[derive(Debug, Clone)]
pub struct CachedQueryPlan {
    /// JOIN 路径: target_table → [(hop_table, source_key, target_key), ...]
    pub join_paths: HashMap<String, Vec<(String, String, String)>>,
    /// 涉及的表
    pub involved_tables: Vec<String>,
    /// 是否使用 JOIN（多表查询）
    pub is_join: bool,
    /// 是否检测到主键等值（快速路径）
    pub is_pk_equality: bool,
    /// 主键值（pk_equality 时有效）
    pub pk_value: Option<i64>,
}

/// 泛型计划缓存实例
pub struct PlanCache<T: Clone + Send + Sync + 'static = CachedQueryPlan> {
    cache: Cache<String, Arc<T>>,
}

/// 全局查询计划缓存
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static PLAN_CACHE: once_cell::sync::Lazy<PlanCache<CachedQueryPlan>> =
    once_cell::sync::Lazy::new(|| PlanCache::new(512));

/// 获取全局缓存的查询计划
pub fn get_plan(pattern_fp: &str) -> Option<CachedQueryPlan> {
    PLAN_CACHE.get_plan(pattern_fp)
}

/// 存入全局查询计划缓存
pub fn put_plan(pattern_fp: String, plan: CachedQueryPlan) {
    PLAN_CACHE.insert_plan(pattern_fp, plan);
}

/// B81: 全局失效——schema/table 变更后必须调用，清理所有实例共享的缓存。
///
/// 当前架构使用全局 static 缓存（S-3 TODO: instance-ize），
/// 多实例共享同一缓存。DDL 操作（drop_table/create_table/alter）后调用此函数，
/// 确保旧 plan 最长存活时间从 300s TTL 降为立即失效。
pub fn invalidate_all_plans() {
    PLAN_CACHE.clear();
}

impl<T: Clone + Send + Sync + 'static> PlanCache<T> {
    /// 创建指定容量的计划缓存
    pub fn new(max_capacity: usize) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(max_capacity as u64)
                .time_to_live(Duration::from_secs(300))
                .initial_capacity(256)
                .build(),
        }
    }

    /// 插入计划
    pub fn insert_plan(&self, fingerprint: String, plan: T) {
        self.cache.insert(fingerprint, Arc::new(plan));
    }

    /// 获取计划
    pub fn get_plan(&self, fingerprint: &str) -> Option<T> {
        self.cache.get(fingerprint).map(|arc| (*arc).clone())
    }

    /// 清空所有缓存计划。schema/table 变更后必须调用，避免返回陈旧计划。
    pub fn clear(&self) {
        self.cache.invalidate_all();
        self.cache.run_pending_tasks();
    }

    /// 缓存条目数
    pub fn len(&self) -> usize {
        self.cache.entry_count() as usize
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
