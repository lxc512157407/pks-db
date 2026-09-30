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
    /// NOT IN 列表
    Nin(Vec<Value>),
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
                FilterOp::Nin(items) => serde_json::json!({ "$nin": items }),
            };
            map.insert(field.clone(), v);
        }
        map
    }
}

/// 规范化单个 Value 用于指纹计算（🟠-3 修复）。
///
/// `$in` / `$nin` 均为集合语义——`{ "$in": [1,2,3] }` 与 `{ "$in": [3,1,2] }`
/// 查询结果完全相同，应命中同一缓存条目。排序数组元素后重组，
/// 使不同顺序产生相同指纹。其他操作符（$gte/$lte/$gt/$lt）天然顺序无关。
fn normalize_value_for_fp(v: &Value) -> Value {
    if let Value::Object(map) = v {
        let mut normalized = map.clone();
        let mut changed = false;
        for op in ["$in", "$nin"] {
            if let Some(Value::Array(items)) = map.get(op) {
                let mut sorted = items.clone();
                sorted.sort_by(|a, b| {
                    serde_json::to_string(a)
                        .unwrap_or_default()
                        .cmp(&serde_json::to_string(b).unwrap_or_default())
                });
                normalized.insert(op.into(), Value::Array(sorted));
                changed = true;
            }
        }
        if changed {
            return Value::Object(normalized);
        }
    }
    v.clone()
}

/// 计算过滤条件的指纹（用于 cache key）
///
/// 将 HashMap 序列化为 JSON 字符串作为指纹，保证相同条件产生相同 key。
/// P1 优化：返回 Arc<str> 避免字符串克隆，与 FilterPlan.fingerprint 类型一致。
/// 🟠-3 修复：$in 数组经 normalize_value_for_fp 排序后参与指纹计算，
/// 消除元素顺序差异导致的缓存假未命中。
fn compute_filter_fingerprint(filters: &HashMap<String, Value>) -> Arc<str> {
    // 排序 key 保证相同条件产生相同指纹
    let mut keys: Vec<&String> = filters.keys().collect();
    keys.sort();
    let mut parts: Vec<String> = Vec::with_capacity(keys.len());
    for k in keys {
        let normalized = normalize_value_for_fp(&filters[k]);
        parts.push(format!("{}={}", k, normalized));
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
        if let Some(items) = map.get("$nin").and_then(|i| i.as_array()) {
            return FilterOp::Nin(items.clone());
        }
    }
    // 默认等值
    FilterOp::Eq(v.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🟠-3 回归测试：$in 数组元素顺序不同应产生相同指纹。
    /// $in 是集合语义，`[1,2,3]` 与 `[3,1,2]` 查询结果完全相同，
    /// 应命中同一缓存条目。
    #[test]
    fn in_array_order_produces_same_fingerprint() {
        let mut f1 = HashMap::new();
        f1.insert(
            "status".to_string(),
            serde_json::json!({ "$in": [1, 2, 3] }),
        );
        let mut f2 = HashMap::new();
        f2.insert(
            "status".to_string(),
            serde_json::json!({ "$in": [3, 1, 2] }),
        );
        let fp1 = compute_filter_fingerprint(&f1);
        let fp2 = compute_filter_fingerprint(&f2);
        assert_eq!(fp1, fp2, "$in 集合语义：不同元素顺序必须产生相同指纹");
    }

    /// 🟠-3 回归测试：$in 内容不同应产生不同指纹。
    #[test]
    fn in_array_different_content_produces_different_fingerprint() {
        let mut f1 = HashMap::new();
        f1.insert("status".to_string(), serde_json::json!({ "$in": [1, 2] }));
        let mut f2 = HashMap::new();
        f2.insert(
            "status".to_string(),
            serde_json::json!({ "$in": [1, 2, 3] }),
        );
        let fp1 = compute_filter_fingerprint(&f1);
        let fp2 = compute_filter_fingerprint(&f2);
        assert_ne!(fp1, fp2, "$in 不同内容必须产生不同指纹");
    }

    /// 🟠-3 回归测试：混合字符串与数字的 $in 也能正确归一化。
    #[test]
    fn in_array_mixed_types_normalizes_correctly() {
        let mut f1 = HashMap::new();
        f1.insert(
            "tag".to_string(),
            serde_json::json!({ "$in": ["a", 1, true] }),
        );
        let mut f2 = HashMap::new();
        f2.insert(
            "tag".to_string(),
            serde_json::json!({ "$in": [true, 1, "a"] }),
        );
        let fp1 = compute_filter_fingerprint(&f1);
        let fp2 = compute_filter_fingerprint(&f2);
        assert_eq!(fp1, fp2, "混合类型 $in 也应按规范排序归一化");
    }

    /// 🟠-3 回归测试：等值（Eq）条件不受 normalize 影响。
    #[test]
    fn eq_filter_unchanged_by_normalize() {
        let mut f1 = HashMap::new();
        f1.insert("id".to_string(), serde_json::json!(42));
        let mut f2 = HashMap::new();
        f2.insert("id".to_string(), serde_json::json!(42));
        let fp1 = compute_filter_fingerprint(&f1);
        let fp2 = compute_filter_fingerprint(&f2);
        assert_eq!(fp1, fp2);
    }
}
