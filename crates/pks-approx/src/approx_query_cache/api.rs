//! 近似查询缓存公共 API
//!
//! 提供实例级缓存操作（executor.approx_cache 实例）。
//!
//! 实现成熟度: [Partial]

use super::cache::{encode_rows_binary, ApproxCache};
use pks_common::change_event::ChangeEvent;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

/// 表变更通知源（pks-approx crate 内窄 trait，plan34 S3-d）。
///
/// 根包 `ObserverSystem` 的 impl 在根包 `src/storage/mod.rs`（孤儿规则：
/// trait 在本 crate、ObserverSystem 在根包，同根包 impl 合法）。语义与
/// `ObserverSystem::register_observer` 一致：注册按表回调，返回观测者 id。
///
/// plan34 S3-e：pks-matview 复用本 trait（物化视图增量维护同源通知面），
/// 补 `unregister_change_observer`（注销——drop_view 时移除观测者）。
pub trait TableChangeNotifier {
    fn register_change_observer(
        &self,
        table: &str,
        callback: Box<dyn Fn(&ChangeEvent) + Send + Sync>,
    ) -> u64;

    /// 注销观测者（返回是否成功移除）。默认 no-op（仅注册消费方可不实现）。
    fn unregister_change_observer(&self, observer_id: u64) -> bool {
        let _ = observer_id;
        false
    }
}

/// 实例级近似查询缓存。
pub struct ApproxQueryCache {
    cache: Arc<RwLock<ApproxCache>>,
    registered_tables: Mutex<Vec<String>>,
}

impl ApproxQueryCache {
    /// 创建默认配置的实例（TTL=60s, max_entries=1000）。
    pub fn new() -> Self {
        Self {
            cache: Arc::new(RwLock::new(ApproxCache::new(60, 1000))),
            registered_tables: Mutex::new(Vec::new()),
        }
    }

    /// 查询缓存（**仅精确匹配**）。
    ///
    /// 🔴 P2 蜕变测试挖出的串结果 bug：指纹原不含 order_by/pagination/distinct，
    /// 导致 DESC 查询命中 ASC 缓存、翻页查询命中未分页缓存。三维度必须参与键。
    ///
    /// 🔴 SLT commute 语料实锤（2026-09-04）：语义近似匹配从精确查询路径移除。
    /// 原"精确 miss → semantic_lookup(cosine≥0.85) 兜底"对**不同 filters** 的同表
    /// 查询返回彼此的缓存结果（`col1 > 0.42` 全表结果被 `col1 > 24.93` 命中，
    /// 特征向量仅 hash_avg 一维不同 → cosine 0.986 ≥ 0.85）。精确查询协议
    /// （DsqpRequest）无任何"允许近似"标记，任何用户都没有签这份误差契约——
    /// 近似兜底只能服务显式 opt-in 的近似查询入口（当前不存在，等真需求
    /// 出现时在请求层加显式开关再启用 semantic_lookup）。
    pub fn get(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
        order_by: &[pks_common::protocol_types::OrderBy],
        pagination: Option<&pks_common::protocol_types::Pagination>,
        distinct: bool,
    ) -> Option<(Vec<u8>, u64)> {
        let key = query_fingerprint(table, filters, fields, order_by, pagination, distinct);
        // 🟠-2 修复（审计报告 27）：锁中毒时不再静默跳过（否则读路径永久 miss），
        // 通过 into_inner() 恢复守卫——ApproxCache 无危险的半完成状态。
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.get_and_touch(&key)
    }

    /// 写入缓存（二进制序列化 + 智能适配）。
    ///
    /// 🔴 键维度与 get 对齐（order_by/pagination/distinct），否则写读键不一致。
    /// 参数即缓存键的完整维度分解，收拢成 struct 会割裂与 get/query_fingerprint 的对称性。
    #[allow(clippy::too_many_arguments)]
    pub fn put<N: TableChangeNotifier + ?Sized>(
        &self,
        observers: &N,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
        order_by: &[pks_common::protocol_types::OrderBy],
        pagination: Option<&pks_common::protocol_types::Pagination>,
        distinct: bool,
        data: Vec<HashMap<String, Value>>,
        total: u64,
    ) {
        if data.len() < 10 {
            return;
        }

        let key = query_fingerprint(table, filters, fields, order_by, pagination, distinct);
        let binary = match encode_rows_binary(&data) {
            Ok(binary) => binary,
            Err(reason) => {
                tracing::warn!(table = %table, reason = %reason, "approx query cache skipped writing");
                return;
            }
        };
        let feature_vec = ApproxCache::filters_to_features(filters);
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.put_binary(key, binary, total, feature_vec);

        // 🟠-2 修复（同 get）：锁中毒时 into_inner() 恢复守卫继续注册
        //（列表最多数百表，无毒可言的纯追加操作）
        let mut tables = self
            .registered_tables
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if !tables.iter().any(|t| t == table) {
            let cache_arc = Arc::clone(&self.cache);
            let _observer_id = observers
                .register_change_observer(table, Box::new(move |event| {
                    let mut cache = cache_arc.write().unwrap_or_else(|p| p.into_inner());
                    cache.invalidate_table(&event.table);
                }));
            tables.push(table.to_string());
        }
    }

    /// 失效指定表的所有缓存。
    pub fn invalidate_table(&self, table: &str) {
        // 🟠-2 修复（审计报告 27）：失效路径中毒时静默跳过 → 陈旧读持续到 TTL。
        // 这是最危险的 fail-open，必须恢复守卫执行失效。
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.invalidate_table(table);
    }

    /// 缓存统计 → (entries, total_hits)。
    pub fn stats(&self) -> (usize, u64) {
        self.cache.read().unwrap_or_else(|p| p.into_inner()).stats()
    }

    /// 配置缓存参数。
    pub fn configure(&self, ttl_secs: u64, max_entries: usize) {
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.default_ttl = ttl_secs;
        cache.max_entries = max_entries;
    }

    /// 清空全部近似查询缓存。
    pub fn clear(&self) {
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        cache.clear();
    }
}

impl Default for ApproxQueryCache {
    fn default() -> Self {
        Self::new()
    }
}

/// 生成查询指纹（纯函数，无状态依赖）。
///
/// 🔴 P2 修复：order_by/pagination/distinct 参与指纹。原实现缺失时
/// DESC 命中 ASC 缓存返回升序数据（mr3 实锤：首个 case 过、第二个
/// case 起必挂——≥10 行才写缓存，恰在 10 行时触发）。
pub fn query_fingerprint(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
    order_by: &[pks_common::protocol_types::OrderBy],
    pagination: Option<&pks_common::protocol_types::Pagination>,
    distinct: bool,
) -> String {
    use std::collections::BTreeMap;
    let sorted_filters: BTreeMap<_, _> = filters.iter().collect();
    let filter_str = serde_json::to_string(&sorted_filters).unwrap_or_default();
    let fields_str = fields.join(",");
    let order_str = order_by
        .iter()
        .map(|o| {
            // nulls_first 必须入指纹（2026-09-08 DuckDB topn 语料实锤，与主缓存
            // fingerprint.rs 同步）：同 field+direction 但 NULLS FIRST/LAST 语义
            // 不同的查询会共享缓存互吃结果。
            let nulls = match o.nulls_first {
                Some(true) => ":nf",
                Some(false) => ":nl",
                None => ":nd",
            };
            format!(
                "{}:{}{}",
                o.field,
                if o.direction == pks_common::protocol_types::types::SortDirection::Desc {
                    "desc"
                } else {
                    "asc"
                },
                nulls
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let page_str = match pagination {
        Some(p) => format!("{}:{}", p.limit, p.offset),
        None => "none".into(),
    };
    format!("{table}:{filter_str}:{fields_str}:{order_str}:{page_str}:{distinct}")
}

// D3：近似缓存全局单例（global_cache + cache_get/put/invalidate_table/stats/configure/clear）
// 已删除——生产走 executor.approx_cache 实例，测试改用本地 ApproxQueryCache::new() 实例。
// query_fingerprint 是纯函数无状态，保留。
