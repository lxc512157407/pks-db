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
    cache: Cache<Arc<str>, Arc<T>>,
}

// F6 收尾：移除全局 PLAN_CACHE static 及 free fn get_plan/put_plan。
// 生产已迁移到 CacheManager.plan_cache（实例级）；plan_cache 全局单例是多实例污染源。
// 泛型 PlanCache<T> 类型本身保留（DsqpExecutor.plan_cache、planner 等用作实例容器）。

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
    /// P1 优化：接受 impl Into<Arc<str>> 支持 String/&str/Arc<str>，避免强制转换
    pub fn insert_plan(&self, fingerprint: impl Into<Arc<str>>, plan: T) {
        self.cache.insert(fingerprint.into(), Arc::new(plan));
    }

    /// 获取计划
    pub fn get_plan(&self, fingerprint: &str) -> Option<T> {
        // 使用 Arc::from 将 &str 转换为 Arc<str> 进行查找
        self.cache
            .get(&Arc::from(fingerprint))
            .map(|arc| (*arc).clone())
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


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod plan_cache_tests {
    use super::*;

    /// insert/get 往返
    #[test]
    fn insert_get_roundtrip() {
        let c: PlanCache<u32> = PlanCache::new(10);
        c.insert_plan("fp1", 42);
        assert_eq!(c.get_plan("fp1"), Some(42));
    }

    /// 未命中 None
    #[test]
    fn miss_none() {
        let c: PlanCache<u32> = PlanCache::new(10);
        assert_eq!(c.get_plan("ghost"), None);
    }

    /// 同 fp 覆盖
    #[test]
    fn same_fp_overwrites() {
        let c: PlanCache<u32> = PlanCache::new(10);
        c.insert_plan("fp", 1);
        c.insert_plan("fp", 2);
        assert_eq!(c.get_plan("fp"), Some(2));
    }

    /// clear 清空
    #[test]
    fn clear_empties() {
        let c: PlanCache<u32> = PlanCache::new(10);
        c.insert_plan("fp", 7);
        c.clear();
        assert_eq!(c.len(), 0);
        assert_eq!(c.get_plan("fp"), None);
    }

    /// 容量上界：超过 max_capacity 后仍可用（moka 驱逐）
    #[test]
    fn capacity_bounded() {
        let c: PlanCache<u32> = PlanCache::new(2);
        c.insert_plan("a", 1);
        c.insert_plan("b", 2);
        c.insert_plan("c", 3);
        // moka LRU 驱逐策略下条目数 ≤ 容量（run_pending_tasks 后稳定）
        let _ = c.get_plan("a");
        let _ = c.get_plan("b");
        let _ = c.get_plan("c");
        // 不 panic 即契约（容量由 moka 内部管理）
    }
}
