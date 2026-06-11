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

    /// 缓存条目数
    pub fn len(&self) -> usize {
        self.cache.entry_count() as usize
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plan_cache_insert_and_get() {
        let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);
        let plan = CachedQueryPlan {
            join_paths: HashMap::new(),
            involved_tables: vec!["users".into()],
            is_join: false,
            is_pk_equality: false,
            pk_value: None,
        };
        cache.insert_plan("fp1".to_string(), plan);
        let got = cache.get_plan("fp1").unwrap();
        assert_eq!(got.involved_tables, vec!["users"]);
        assert!(!got.is_join);
        assert!(cache.get_plan("nonexistent").is_none());
    }

    #[test]
    fn test_plan_cache_overwrite() {
        let cache = PlanCache::new(64);
        cache.insert_plan(
            "dup".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec!["t1".into()],
                is_join: false,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        cache.insert_plan(
            "dup".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec!["t2".into()],
                is_join: true,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        let got = cache.get_plan("dup").unwrap();
        assert_eq!(got.involved_tables, vec!["t2"]);
        assert!(got.is_join);
    }

    #[test]
    fn test_plan_cache_empty() {
        let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn test_plan_cache_len_and_is_empty() {
        let cache = PlanCache::new(128);
        assert!(cache.is_empty());
        cache.insert_plan(
            "fp_len".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec![],
                is_join: false,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        assert!(cache.get_plan("fp_len").is_some());
    }

    #[test]
    fn test_plan_cache_zero_capacity() {
        let cache = PlanCache::new(0);
        assert!(cache.is_empty());
        cache.insert_plan(
            "zero".to_string(),
            CachedQueryPlan {
                join_paths: HashMap::new(),
                involved_tables: vec![],
                is_join: false,
                is_pk_equality: false,
                pk_value: None,
            },
        );
        let _ = cache.get_plan("zero");
    }

    #[test]
    fn test_global_plan_cache_put_and_get() {
        let plan = CachedQueryPlan {
            join_paths: HashMap::new(),
            involved_tables: vec!["users".into()],
            is_join: false,
            is_pk_equality: false,
            pk_value: None,
        };
        put_plan("gpc_test".to_string(), plan);
        let got = get_plan("gpc_test");
        assert!(got.is_some());
        assert_eq!(got.unwrap().involved_tables, vec!["users"]);
    }
}
