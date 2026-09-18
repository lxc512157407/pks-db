//! DataFusion 查询结果缓存（Phase 2：执行层缓存 + SQL模式缓存）。
//!
//! 设计目标（docs/plan-datafusion-integration.md §2.2）：
//! 复杂查询（JOIN/聚合，无法走 DSQP）**首次**经 DataFusion 执行后，结果按精确 SQL 键缓存；
//! 后续相同查询命中缓存直接返回，避免重复执行昂贵的 JOIN/聚合。
//!
//! 🎯 SQL模式缓存（新增）：
//! - 缓存解析后的SQL结构（AST），相同结构不同参数的查询复用解析结果
//! - 避免重复解析相同SQL模式的性能开销
//! - 与结果缓存分层：模式缓存（解析层）+ 结果缓存（执行层）
//!
//! 实现：moka TinyLFU + 内置 TTL + 容量淘汰（复用 PKS-DB 已有依赖，零新增 crate）。
//! `RecordBatch` 内部 Arc 引用计数，克隆零拷贝，缓存代价低。
//!
//! > 缓存只作用于 DataFusion（复杂查询）路径；简单 DSQP 查询由引擎自身的 `CacheManager` 负责，
//! > 两层职责分离，互不侵入。失效管理（DELETE 事件）见 Phase 3。

use datafusion::arrow::record_batch::RecordBatch;
use moka::sync::Cache;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[cfg(feature = "sql-compat")]
use sqlparser::ast::Statement;

/// 默认 TTL（秒）：复杂查询结果默认缓存 5 分钟。
pub const DEFAULT_TTL_SECS: u64 = 300;
/// 默认最大条目数。
pub const DEFAULT_MAX_ENTRIES: u64 = 1024;
/// 🟡-17a.3：每张表反查映射 Vec 的最大长度（防止高频查询变化下无限增长）。
/// 超出后丢弃最旧条目（FIFO 语义，Phase 3 将改为按表失效时按需清理）。
pub const MAX_TABLE_KEYS_PER_TABLE: usize = 50_000;

/// 缓存命中/未命中统计（观测用）。
#[derive(Debug, Default, Clone, Copy)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub ast_hits: u64, // 🎯 新增：AST模式缓存命中统计
}

/// DataFusion 执行结果缓存 + SQL模式缓存。
pub struct DataFusionCache {
    /// 精确 SQL → 结果批次（Arc 包裹，克隆廉价）。
    execution: Cache<String, Arc<Vec<RecordBatch>>>,
    /// SQL模式 → 解析后的AST（复用解析结果）
    #[cfg(feature = "sql-compat")]
    ast_pattern: Cache<String, Arc<Statement>>,
    /// 表 → 缓存键的反查映射（供 Phase 3 按表失效；Phase 2 仅记录）。
    table_keys: RwLock<std::collections::HashMap<String, Vec<String>>>,
    hits: AtomicU64,
    misses: AtomicU64,
    #[cfg(feature = "sql-compat")]
    ast_hits: AtomicU64, // 模式缓存命中统计
}

impl DataFusionCache {
    /// 用默认 TTL / 容量创建。
    pub fn new() -> Self {
        Self::with_config(DEFAULT_TTL_SECS, DEFAULT_MAX_ENTRIES)
    }

    /// 自定义 TTL（秒）与最大条目数。
    pub fn with_config(ttl_secs: u64, max_entries: u64) -> Self {
        Self {
            execution: Cache::builder()
                .max_capacity(max_entries)
                .time_to_live(Duration::from_secs(ttl_secs))
                .initial_capacity(128)
                .build(),
            #[cfg(feature = "sql-compat")]
            ast_pattern: Cache::builder()
                .max_capacity(max_entries / 2) // 模式缓存容量较小
                .time_to_live(Duration::from_secs(ttl_secs * 2)) // 模式缓存TTL更长
                .initial_capacity(64)
                .build(),
            table_keys: RwLock::new(std::collections::HashMap::new()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            #[cfg(feature = "sql-compat")]
            ast_hits: AtomicU64::new(0),
        }
    }

    /// 查询执行缓存。命中计 hits，未命中计 misses。
    pub fn get_execution(&self, sql: &str) -> Option<Arc<Vec<RecordBatch>>> {
        let v = self.execution.get(sql);
        if v.is_some() {
            self.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        v
    }

    /// 写入执行缓存，并记录涉及的表（供 Phase 3 按表失效）。
    pub fn put_execution(&self, sql: &str, batches: Arc<Vec<RecordBatch>>, tables: &[String]) {
        self.execution.insert(sql.to_string(), batches);
        if let Ok(mut map) = self.table_keys.write() {
            for t in tables {
                // 🟡-17a.3：Vec 加上限，超出丢弃最旧（与 moka 的 LRU 语义一致，
                // 且最旧的 SQL 大概率已从 execution 缓存淘汰，反查映射失去意义）。
                let keys = map.entry(t.clone()).or_default();
                keys.push(sql.to_string());
                if keys.len() > MAX_TABLE_KEYS_PER_TABLE {
                    let drop_n = keys.len() - MAX_TABLE_KEYS_PER_TABLE;
                    keys.drain(0..drop_n);
                }
            }
        }
    }

    /// 清空全部缓存（包括执行缓存和模式缓存）。
    pub fn invalidate_all(&self) {
        self.execution.invalidate_all();
        #[cfg(feature = "sql-compat")]
        {
            self.ast_pattern.invalidate_all();
            self.ast_pattern.run_pending_tasks();
        }
        self.execution.run_pending_tasks();
        if let Ok(mut map) = self.table_keys.write() {
            map.clear();
        }
    }

    /// 失效涉及指定表的全部缓存（Phase 3 DELETE 事件调用）。
    pub fn invalidate_table(&self, table: &str) {
        let keys: Vec<String> = self
            .table_keys
            .read()
            .ok()
            .and_then(|m| m.get(table).cloned())
            .unwrap_or_default();
        for k in &keys {
            self.execution.invalidate(k);
        }
        if let Ok(mut map) = self.table_keys.write() {
            map.remove(table);
        }
    }

    /// 🎯 新增：获取AST模式缓存
    #[cfg(feature = "sql-compat")]
    pub fn get_ast_pattern(&self, pattern: &str) -> Option<Arc<Statement>> {
        let v = self.ast_pattern.get(pattern);
        if v.is_some() {
            self.ast_hits.fetch_add(1, Ordering::Relaxed);
        }
        v
    }

    /// 🎯 新增：存入AST模式缓存
    #[cfg(feature = "sql-compat")]
    pub fn put_ast_pattern(&self, pattern: String, stmt: Arc<Statement>) {
        self.ast_pattern.insert(pattern, stmt);
    }

    /// 当前命中/未命中统计。
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            #[cfg(feature = "sql-compat")]
            ast_hits: self.ast_hits.load(Ordering::Relaxed),
            #[cfg(not(feature = "sql-compat"))]
            ast_hits: 0,
        }
    }
}

impl Default for DataFusionCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::Int64Array;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;

    fn dummy_batch(n: i64) -> RecordBatch {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Int64, false)]));
        RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![n]))]).unwrap()
    }

    #[test]
    fn cache_hit_and_miss_stats() {
        let cache = DataFusionCache::new();
        assert!(cache.get_execution("SELECT 1").is_none());
        cache.put_execution(
            "SELECT 1",
            Arc::new(vec![dummy_batch(1)]),
            &["t".to_string()],
        );
        assert!(cache.get_execution("SELECT 1").is_some());
        assert!(cache.get_execution("SELECT 2").is_none()); // 不同键 → miss
        let s = cache.stats();
        assert_eq!(s.misses, 2);
        assert_eq!(s.hits, 1);
    }

    #[test]
    fn invalidate_table_drops_related_entries() {
        let cache = DataFusionCache::new();
        cache.put_execution("Q1", Arc::new(vec![dummy_batch(1)]), &["users".to_string()]);
        cache.put_execution(
            "Q2",
            Arc::new(vec![dummy_batch(2)]),
            &["orders".to_string()],
        );
        assert!(cache.get_execution("Q1").is_some());
        cache.invalidate_table("users");
        assert!(
            cache.get_execution("Q1").is_none(),
            "Q1 涉及 users 应被失效"
        );
        assert!(cache.get_execution("Q2").is_some(), "Q2 涉及 orders 应保留");
    }

    #[test]
    fn invalidate_table_unknown_table_is_noop() {
        let cache = DataFusionCache::new();
        cache.put_execution("Q1", Arc::new(vec![dummy_batch(1)]), &["users".to_string()]);
        cache.invalidate_table("ghost");
        assert!(cache.get_execution("Q1").is_some(), "未知表失效必须零影响");
    }

    #[test]
    fn invalidate_table_clears_reverse_map_entry() {
        // 失效后重复调用必须幂等（table_keys 条目已移除）
        let cache = DataFusionCache::new();
        cache.put_execution("Q1", Arc::new(vec![dummy_batch(1)]), &["users".to_string()]);
        cache.invalidate_table("users");
        cache.invalidate_table("users");
        assert!(cache.get_execution("Q1").is_none());
    }

    #[test]
    fn invalidate_all_clears_execution_and_reverse_map() {
        let cache = DataFusionCache::new();
        cache.put_execution("Q1", Arc::new(vec![dummy_batch(1)]), &["users".to_string()]);
        cache.put_execution("Q2", Arc::new(vec![dummy_batch(2)]), &["orders".to_string()]);
        cache.invalidate_all();
        assert!(cache.get_execution("Q1").is_none());
        assert!(cache.get_execution("Q2").is_none());
        // 反查映射已清：再失效单表不再有可删条目（无 panic 即可）
        cache.invalidate_table("users");
    }

    #[test]
    fn multi_table_entry_invalidated_by_any_involved_table() {
        let cache = DataFusionCache::new();
        cache.put_execution(
            "Q1",
            Arc::new(vec![dummy_batch(1)]),
            &["a".to_string(), "b".to_string()],
        );
        cache.invalidate_table("b");
        assert!(
            cache.get_execution("Q1").is_none(),
            "多表涉及的条目按任一表失效"
        );
    }

    #[test]
    fn capacity_config_accepted_and_hot_key_roundtrips() {
        // 容量语义归 moka（淘汰是最终一致的，本侧不锁第三方面）；
        // 这里锁 with_config 的容量参数可接受 + 容量内的热键往返
        let cache = DataFusionCache::with_config(DEFAULT_TTL_SECS, 1);
        cache.put_execution("Q1", Arc::new(vec![dummy_batch(1)]), &[]);
        assert!(cache.get_execution("Q1").is_some(), "容量内热键必须命中");
    }

    #[test]
    fn ttl_zero_config_accepted() {
        // ttl=0 边界：构造不 panic（moka 语义：立即过期）
        let cache = DataFusionCache::with_config(0, 16);
        cache.put_execution("Q1", Arc::new(vec![dummy_batch(1)]), &[]);
        let _ = cache.get_execution("Q1");
    }

    #[test]
    fn stats_are_additive() {
        let cache = DataFusionCache::new();
        let _ = cache.get_execution("A"); // miss
        let _ = cache.get_execution("B"); // miss
        cache.put_execution("C", Arc::new(vec![dummy_batch(3)]), &[]);
        let _ = cache.get_execution("C"); // hit
        let _ = cache.get_execution("C"); // hit
        let s = cache.stats();
        assert_eq!((s.hits, s.misses), (2, 2));
    }

    #[test]
    fn reverse_map_fifo_cap_enforced() {
        // MAX_TABLE_KEYS_PER_TABLE 上限：超出丢最旧（不 panic、不无界增长）
        let cache = DataFusionCache::new();
        let table = "hot".to_string();
        for i in 0..(MAX_TABLE_KEYS_PER_TABLE + 10) {
            cache.put_execution(
                &format!("Q{i}"),
                Arc::new(vec![dummy_batch(i as i64)]),
                &[table.clone()],
            );
        }
        // 容量以上条目已淘汰，get 全 miss；关键是不 panic 且 map 截断
        cache.invalidate_table(&table);
    }

    #[cfg(feature = "sql-compat")]
    #[test]
    fn ast_pattern_cache_roundtrip_and_stats() {
        use crate::sql_compat::parser::parse_sql;
        let cache = DataFusionCache::new();
        assert!(cache.get_ast_pattern("SELECT 1").is_none(), "初始未命中");
        let stmt = parse_sql("SELECT 1").unwrap().pop().unwrap();
        cache.put_ast_pattern("SELECT 1".to_string(), Arc::new(stmt));
        assert!(cache.get_ast_pattern("SELECT 1").is_some());
        let s = cache.stats();
        assert_eq!(s.ast_hits, 1, "AST 命中必须计入 ast_hits");
    }

    #[cfg(feature = "sql-compat")]
    #[test]
    fn ast_pattern_invalidated_by_invalidate_all() {
        use crate::sql_compat::parser::parse_sql;
        let cache = DataFusionCache::new();
        let stmt = parse_sql("SELECT 2").unwrap().pop().unwrap();
        cache.put_ast_pattern("SELECT 2".to_string(), Arc::new(stmt));
        cache.invalidate_all();
        assert!(cache.get_ast_pattern("SELECT 2").is_none(), "ALL 失效必须含模式缓存");
    }
}
