/// Result Cache - 查询结果精确匹配缓存
///
/// S-3 修复：从全局静态改为实例级 ResultCache
use crate::protocol::DsqpResponse;
use moka::sync::Cache;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::CacheStats;

/// 实例级结果缓存
pub struct ResultCache {
    /// 查询结果缓存 - moka TinyLFU + 内置 TTL
    cache: Cache<String, Arc<DsqpResponse>>,
    /// 表 → 指纹映射（用于 invalidate_table 批量失效）
    table_fp_mapping: RwLock<HashMap<String, Vec<String>>>,
    /// 命中计数器
    hit_count: AtomicU64,
}

/// 🟡-1 修复（08-cache 审计）：每表 fp 映射条目上限。
/// 超过此值时从头部截断，防止长期运行下 Vec 无限累积过期 fp。
/// moka cache max_capacity=8192 + TTL=60s 限制速率，但 Vec 只在 DDL 时清空——
/// 长期不变的表 + 极高查询多样性可能累积。截断为兜底防御。
///
/// 🟠-2 审计复核（Batch 02）：截断**不会导致 invalidate_table 遗漏活条目**。
/// 原因：moka max_capacity=8192，任意时刻单表最多 8192 条活缓存；
/// 而 50_000 >> 8192，被截断丢弃的 fp 早已被 moka 自身 LRU/TTL 驱逐，
/// invalidate_table 对它们调用 cache.invalidate() 也是空操作。
/// 因此截断仅约束 Vec 内存（~50k×50B ≈ 2.5MB/表），不影响失效正确性。
const MAX_TABLE_FP_ENTRIES: usize = 50_000;

impl ResultCache {
    /// 创建新的结果缓存
    ///
    /// - `ttl_secs`: 缓存 TTL（秒）
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(8192)
                .time_to_live(Duration::from_secs(ttl_secs))
                .initial_capacity(1024)
                .build(),
            table_fp_mapping: RwLock::new(HashMap::new()),
            hit_count: AtomicU64::new(0),
        }
    }

    /// 获取缓存的查询结果
    pub fn get(&self, fp: &str) -> Option<Arc<DsqpResponse>> {
        let hit = self.cache.get(fp);
        if hit.is_some() {
            self.hit_count.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    /// 存入查询结果缓存
    ///
    /// `table_key` 必须与 `invalidate_table` 的 key 一致。
    pub fn put(&self, fp: String, response: DsqpResponse, table_key: &str) -> Arc<DsqpResponse> {
        self.record_table_fp(table_key, &fp);
        let arc = Arc::new(response);
        self.cache.insert(fp, Arc::clone(&arc));
        arc
    }

    /// 清空所有查询缓存
    pub fn clear(&self) {
        self.cache.invalidate_all();
        self.cache.run_pending_tasks();
        if let Ok(mut mapping) = self.table_fp_mapping.write() {
            mapping.clear();
        }
    }

    /// 使指定表的所有查询缓存失效
    ///
    /// 原子性地获取并删除表映射，消除竞态窗口。
    pub fn invalidate_table(&self, table: &str) {
        let fps = if let Ok(mut mapping) = self.table_fp_mapping.write() {
            mapping.remove(table).unwrap_or_default()
        } else {
            Vec::new()
        };

        for fp in &fps {
            self.cache.invalidate(fp);
        }
        self.cache.run_pending_tasks();
    }

    /// 记录表与指纹的映射关系
    ///
    /// 🟡-1 修复：Vec 超过 MAX_TABLE_FP_ENTRIES 时从头部截断，
    /// 防止长期运行下 Vec 无限累积过期 fp 导致内存浪费。
    fn record_table_fp(&self, table: &str, fp: &str) {
        if let Ok(mut mapping) = self.table_fp_mapping.write() {
            let fps = mapping.entry(table.to_string()).or_default();
            if !fps.iter().any(|existing| existing == fp) {
                fps.push(fp.to_string());
                // 截断兜底：超过上限时丢弃最旧的指纹（FIFO）
                if fps.len() > MAX_TABLE_FP_ENTRIES {
                    let drop_count = fps.len() - MAX_TABLE_FP_ENTRIES;
                    fps.drain(..drop_count);
                }
            }
        }
    }

    /// 查询缓存统计
    ///
    /// 🟠 观测修正：moka 内部任务（淘汰/过期清理）是异步结算，直接读 entry_count
    /// 会返回滞后的"pending"值。为保证监控 API 准确性，stats() 在读取前先结算
    /// 待处理任务——监控是冷路径，开销可接受。
    pub fn stats(&self) -> CacheStats {
        self.cache.run_pending_tasks();
        CacheStats {
            entries: self.cache.entry_count() as usize,
            total_hits: self.hit_count.load(Ordering::Relaxed),
        }
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod result_cache_tests {
    use super::*;
    use crate::protocol::DsqpResponse;
    use serde_json::json;

    fn resp(v: &str) -> DsqpResponse {
        DsqpResponse {
            status: "success".into(),
            data: vec![json!({"v": v}).as_object().unwrap().clone().into_iter().collect()],
            ..Default::default()
        }
    }

    /// put/get 往返：Arc 共享同一响应
    #[test]
    fn put_get_roundtrip() {
        let c = ResultCache::new(60);
        let fp = c.put("fp1".to_string(), resp("r1"), "users");
        let hit = c.get("fp1").expect("命中");
        assert_eq!(hit.data[0].get("v"), Some(&json!("r1")));
        assert_eq!(Arc::as_ptr(&fp), Arc::as_ptr(&hit), "put 返回 Arc 与缓存同源");
    }

    /// 未命中 → None
    #[test]
    fn miss_returns_none() {
        let c = ResultCache::new(60);
        assert!(c.get("ghost").is_none());
    }

    /// invalidate_table：按表批量失效（同表其他 fp 失效，跨表不受影响）
    #[test]
    fn invalidate_table_scopes() {
        let c = ResultCache::new(60);
        c.put("fp_users_1".to_string(), resp("u1"), "users");
        c.put("fp_users_2".to_string(), resp("u2"), "users");
        c.put("fp_orders_1".to_string(), resp("o1"), "orders");

        c.invalidate_table("users");

        assert!(c.get("fp_users_1").is_none(), "users fp1 失效");
        assert!(c.get("fp_users_2").is_none(), "users fp2 失效");
        assert!(c.get("fp_orders_1").is_some(), "orders 不受影响");
    }

    /// clear 全清
    #[test]
    fn clear_empties() {
        let c = ResultCache::new(60);
        c.put("fp_a".to_string(), resp("a"), "t");
        c.clear();
        assert!(c.get("fp_a").is_none());
        // clear 后 invalidate_table 仍可用（mapping 已清）
        c.invalidate_table("t");
    }

    /// hit_count：命中累加
    #[test]
    fn hit_count_accumulates() {
        let c = ResultCache::new(60);
        c.put("fp".to_string(), resp("x"), "t");
        let st = c.stats();
        assert_eq!(st.total_hits, 0, "put 不计命中");
        let _ = c.get("fp");
        let st2 = c.stats();
        assert_eq!(st2.total_hits, 1, "一次 get 命中");
    }
}
