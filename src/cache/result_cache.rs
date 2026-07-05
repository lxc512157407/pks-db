/// Result Cache - 查询结果精确匹配缓存
use crate::protocol::DsqpResponse;
use moka::sync::Cache;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock as StdRwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::CacheStats;

// A42: 全局命中计数器 - 追踪结果缓存命中次数
// STATIC_OK: 原子命中计数器
static HIT_COUNT: AtomicU64 = AtomicU64::new(0);

// A47: 自适应缓存模式追踪器 - 记录表/操作命中模式，用于推荐缓存策略
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static PATTERN_TRACKER: once_cell::sync::Lazy<Mutex<crate::storage::adaptive_cache::QueryTracker>> =
    once_cell::sync::Lazy::new(|| Mutex::new(crate::storage::adaptive_cache::QueryTracker::new()));

/// 全局查询缓存 - moka TinyLFU + 内置 TTL + 线程安全
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static QUERY_CACHE: once_cell::sync::Lazy<Cache<String, Arc<DsqpResponse>>> =
    once_cell::sync::Lazy::new(|| {
        Cache::builder()
            .max_capacity(8192)
            .time_to_live(Duration::from_secs(60))
            .initial_capacity(1024)
            .build()
    });

/// 表 → 指纹映射（用于 invalidate_table 批量失效）
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static TABLE_FP_MAPPING: once_cell::sync::Lazy<StdRwLock<HashMap<String, Vec<String>>>> =
    once_cell::sync::Lazy::new(|| StdRwLock::new(HashMap::new()));

/// 获取缓存的查询结果
pub fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    let hit = QUERY_CACHE.get(fp);
    if let Some(ref resp) = hit {
        // A42: 命中时递增计数器
        HIT_COUNT.fetch_add(1, Ordering::Relaxed);
        // A47: 记录命中模式（cache_hit=true）
        if let Ok(mut tracker) = PATTERN_TRACKER.lock() {
            tracker.track(&resp.table, &resp.operation, true, 0);
        }
    }
    hit
}

/// 存入查询结果缓存
///
/// `table_key` 必须与 `invalidate_table` 的 key 一致（即 `cache_table_key` 的返回值），
/// 否则写操作后缓存无法失效（回归 bug 防护）。
pub fn put(
    fp: String,
    response: DsqpResponse,
    _ttl: Option<Duration>,
    table_key: &str,
) -> Arc<DsqpResponse> {
    record_table_fp(table_key, &fp);
    // A47: 记录未命中模式（put 表示缓存未命中后回填）
    {
        let (table, operation) = (response.table.clone(), response.operation.clone());
        if let Ok(mut tracker) = PATTERN_TRACKER.lock() {
            tracker.track(&table, &operation, false, 0);
        }
    }
    let arc = Arc::new(response);
    QUERY_CACHE.insert(fp, Arc::clone(&arc));
    // A47: 消费 cache_recommendations — 对冷数据（Lru 策略）的表执行缓存淘汰
    let current_table = arc.table.clone();
    for rec in cache_recommendations() {
        // 跳过当前表（刚插入），仅淘汰其他被判定为冷数据的表
        if rec.table != current_table
            && matches!(
                rec.strategy,
                crate::storage::adaptive_cache::CacheStrategy::Lru
            )
        {
            invalidate_table(&rec.table);
        }
    }
    arc
}

/// 清空所有查询缓存
pub fn clear() {
    QUERY_CACHE.invalidate_all();
    QUERY_CACHE.run_pending_tasks();
    if let Ok(mut mapping) = TABLE_FP_MAPPING.write() {
        mapping.clear();
    }
}

/// 使指定表的所有查询缓存失效
///
/// BUG-CACHE-01 修复：消除 TOCTOU 竞态条件
/// 原实现先获取读锁复制指纹列表，释放读锁后失效缓存，最后获取写锁删除映射。
/// 在读锁释放和写锁获取之间，可能有新指纹被添加但不会被失效，导致缓存污染。
///
/// 修复方案：一次性获取写锁，原子性地获取并删除表映射，消除竞态窗口。
pub fn invalidate_table(table: &str) {
    let fps = if let Ok(mut mapping) = TABLE_FP_MAPPING.write() {
        // 在写锁内原子性地获取并删除表映射，消除竞态窗口
        mapping.remove(table).unwrap_or_default()
    } else {
        Vec::new()
    };

    // 释放写锁后再失效缓存（可选优化：减少写锁持有时间）
    for fp in &fps {
        QUERY_CACHE.invalidate(fp);
    }
    QUERY_CACHE.run_pending_tasks();
}

/// 记录表与指纹的映射关系
pub fn record_table_fp(table: &str, fp: &str) {
    if let Ok(mut mapping) = TABLE_FP_MAPPING.write() {
        let fps = mapping.entry(table.to_string()).or_default();
        if !fps.iter().any(|existing| existing == fp) {
            fps.push(fp.to_string());
        }
    }
}

/// 查询缓存统计
pub fn stats() -> CacheStats {
    CacheStats {
        entries: QUERY_CACHE.entry_count() as usize,
        total_hits: HIT_COUNT.load(Ordering::Relaxed),
    }
}

/// A47: 基于记录的查询模式生成自适应缓存策略推荐
pub fn cache_recommendations() -> Vec<crate::storage::adaptive_cache::CacheRecommendation> {
    match PATTERN_TRACKER.lock() {
        Ok(tracker) => tracker.recommend(),
        Err(_) => Vec::new(),
    }
}
