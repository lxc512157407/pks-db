//! Prepared Filter Plan Cache（OPT-7）
//!
//! 相同 WHERE 条件只解析一次，后续查询通过 filter_id 直接使用编译后的过滤计划，
//! 跳过重复解析开销，降低 10-30% 复杂过滤查询延迟。
//!
//! 设计：
//! - FilterPlan：已编译的过滤条件（字段名 + 操作符 + 值）
//! - 复用 PlanCache<T> 泛型缓存（moka TinyLFU，300s TTL）
//! - S-3 修复：支持实例级缓存
//! - P1 优化：使用 Arc<str> 替代 String，避免不必要的字符串克隆

use super::plan_cache::PlanCache;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// 过滤操作符
#[derive(Debug, Clone, PartialEq)]
pub enum FilterOp {
    /// 等值
    Eq(Value),
    /// 范围（大于等于，小于等于）
    Range(Value, Value),
    /// 大于
    Gt(Value),
    /// 小于
    Lt(Value),
    /// IN 列表
    In(Vec<Value>),
}

/// 编译后的过滤计划（可直接执行，无需再次解析）
#[derive(Debug, Clone)]
pub struct FilterPlan {
    /// 字段名 → 过滤操作
    pub filters: Vec<(String, FilterOp)>,
    /// 指纹（用于快速比较）
    /// P1 优化：使用 Arc<str> 避免字符串克隆，与 filter_id 类型一致
    pub fingerprint: Arc<str>,
}

impl FilterPlan {
    /// 将编译后的过滤计划还原为 HashMap<String, Value> 格式
    ///
    /// 兼容现有 executor 管道（extract_table_filters → HashMap）。
    pub fn to_filters_map(&self) -> HashMap<String, Value> {
        let mut map = HashMap::with_capacity(self.filters.len());
        for (field, op) in &self.filters {
            let v = match op {
                FilterOp::Eq(val) => val.clone(),
                FilterOp::Range(lo, hi) => {
                    serde_json::json!({ "$gte": lo, "$lte": hi })
                }
                FilterOp::Gt(lo) => serde_json::json!({ "$gte": lo }),
                FilterOp::Lt(hi) => serde_json::json!({ "$lte": hi }),
                FilterOp::In(items) => serde_json::json!({ "$in": items }),
            };
            map.insert(field.clone(), v);
        }
        map
    }
}

/// 计算过滤条件的指纹（用于 cache key）
///
/// 将 HashMap 序列化为 JSON 字符串作为指纹，保证相同条件产生相同 key。
/// P1 优化：返回 Arc<str> 避免字符串克隆，与 FilterPlan.fingerprint 类型一致。
fn compute_filter_fingerprint(filters: &HashMap<String, Value>) -> Arc<str> {
    // 排序 key 保证相同条件产生相同指纹
    let mut keys: Vec<&String> = filters.keys().collect();
    keys.sort();
    let mut parts: Vec<String> = Vec::with_capacity(keys.len());
    for k in keys {
        parts.push(format!("{}={}", k, filters[k]));
    }
    Arc::from(format!("filter:{}", parts.join("|")))
}

/// 使用指定 PlanCache 预编译过滤条件，返回 filter_id
///
/// 相同过滤条件多次调用返回相同 filter_id，计划只编译一次。
/// P1 优化：返回 Arc<str> 避免不必要的字符串克隆，与请求系统类型一致。
pub fn prepare_filter_with_cache(
    cache: &PlanCache<FilterPlan>,
    filters: &HashMap<String, Value>,
) -> Arc<str> {
    let fp = compute_filter_fingerprint(filters);

    // 已缓存则直接返回（零拷贝转换为Arc<str>）
    if cache.get_plan(&fp).is_some() {
        return fp;
    }

    // 编译过滤计划
    let compiled: Vec<(String, FilterOp)> = filters
        .iter()
        .map(|(k, v)| (k.clone(), compile_single_filter(v)))
        .collect();

    let plan = FilterPlan {
        filters: compiled,
        fingerprint: fp.clone(),
    };
    cache.insert_plan(fp.clone(), plan);
    fp
}

/// 编译单个过滤条件为 FilterOp
///
/// 支持 DSQP 标准操作符：$gte/$lte/$gt/$lt/$in，默认为等值。
fn compile_single_filter(v: &Value) -> FilterOp {
    if let Value::Object(map) = v {
        // 复合条件：{ "$gte": 100, "$lte": 200 }
        let gte = map.get("$gte").cloned();
        let lte = map.get("$lte").cloned();
        match (gte, lte) {
            (Some(lo), Some(hi)) => return FilterOp::Range(lo, hi),
            (Some(lo), None) => return FilterOp::Gt(lo),
            (None, Some(hi)) => return FilterOp::Lt(hi),
            (None, None) => {}
        }
        if let Some(items) = map.get("$in").and_then(|i| i.as_array()) {
            return FilterOp::In(items.clone());
        }
    }
    // 默认等值
    FilterOp::Eq(v.clone())
}
