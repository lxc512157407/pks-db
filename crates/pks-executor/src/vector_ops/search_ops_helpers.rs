//! 搜索操作辅助函数模块
//!
//! 从 search_ops.rs 提取的独立辅助函数：
//! 1. 二进制元数据匹配
//! 2. 搜索结果构建
//! 3. 算法选择与分发

use crate::storage::vector::{DistanceMetric, VectorStore, meta_lookup};
use serde_json::{Value, json};
use std::collections::HashMap;

// ========================================================================
// 二进制元数据匹配
// ========================================================================

/// 二进制元数据匹配
///
/// 直接在二进制 KV 中查找，无需 JSON 解析。
/// filters 中的每个 key-value 必须在二进制元数据中存在且值相等。
/// （A③ 2026-10-24：pub(super)→pub(crate)——state 路径的图遍历元数据过滤
/// （`knn_graph_filtered_search_meta`）复用本比较器，禁止出现第二套。）
pub(crate) fn match_binary_meta(meta_bytes: &[u8], filters: &HashMap<String, Value>) -> bool {
    if meta_bytes.is_empty() {
        return false;
    }
    for (key, expected) in filters {
        let key_bytes = key.as_bytes();
        let actual = match meta_lookup(meta_bytes, key_bytes) {
            Some(v) => v,
            None => return false,
        };
        let actual_str = std::str::from_utf8(actual).unwrap_or("");
        if !value_match_str(actual_str, expected) {
            return false;
        }
    }
    true
}

/// 值匹配：二进制值（字符串形式）vs JSON Value
///
/// plan24 P1-B：支持操作子对象形态——`{"$in": [v1, v2, ...]}`（归属组过滤
/// 注入的数组语义，owner_read_decision::Inject 产出该形态）。普通标量匹配
/// 行为不变。
///
/// 注意编码约定：`meta_codec::encode_meta_from_json` 用 `Value::to_string()`
/// 序列化值——字符串值的存储形态**带 JSON 引号**（`"tag"` 存为 `"\"tag\""`）。
/// 比较前须先把 actual 做 JSON 反序列化剥引号（失败则按原文比对，兼容既有
/// 裸串写入方）。
pub(super) fn value_match_str(actual: &str, expected: &Value) -> bool {
    match expected {
        // $in 数组：actual 须与数组任一元素（按标量规则）相等。
        Value::Object(map) => {
            if let Some(Value::Array(candidates)) = map.get("$in") {
                candidates.iter().any(|c| value_match_scalar(actual, c))
            } else {
                false
            }
        }
        scalar => value_match_scalar(actual, scalar),
    }
}

/// actual 按 JSON 字符串解码（去引号）；非合法 JSON 或非字符串 → 原文。
fn unquote(actual: &str) -> &str {
    let trimmed = actual.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        actual
    }
}

/// 标量等值比较（$in 以外的既有语义，原样保留 + 去引号容错）。
fn value_match_scalar(actual: &str, expected: &Value) -> bool {
    let actual = unquote(actual);
    match expected {
        Value::String(s) => actual == s,
        Value::Number(n) => {
            if let Ok(f) = actual.parse::<f64>()
                && let Some(en) = n.as_f64()
            {
                return (f - en).abs() < f64::EPSILON;
            }
            actual == n.to_string()
        }
        Value::Bool(b) => actual == b.to_string(),
        _ => actual == expected,
    }
}

// ========================================================================
// 搜索结果构建
// ========================================================================

/// 构建向量搜索结果（接口层：二进制 → JSON）
pub(super) fn build_search_results(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results
        .into_iter()
        .filter(|r| threshold.is_none_or(|t| r.score >= t))
        .map(|r| {
            let mut row = HashMap::new();
            row.insert("_id".into(), json!(r.id));
            row.insert("_score".into(), json!(r.score));
            if let Some(meta) = store.get_metadata(r.id) {
                row.insert("_metadata".into(), json!(meta));
            }
            row
        })
        .collect()
}

/// TranSQL+ 重排序后的结果构建（接受 (VectorId, f32) 元组）
pub(super) fn build_search_results_raw(
    results: Vec<(crate::storage::vector::VectorId, f32)>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results
        .into_iter()
        .filter(|(_, score)| threshold.is_none_or(|t| *score >= t))
        .map(|(id, score)| {
            let mut row = HashMap::new();
            row.insert("_id".into(), json!(id));
            row.insert("_score".into(), json!(score));
            if let Some(meta) = store.get_metadata(id) {
                row.insert("_metadata".into(), json!(meta));
            }
            row
        })
        .collect()
}

/// 构建向量搜索结果（公共接口，供 vector_search 模块使用）
pub(crate) fn build_search_results_public(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    build_search_results(results, threshold, store)
}

// ========================================================================
// 算法选择与分发
// ========================================================================

/// 算法选择 — 从 execute_vector_search 拆分
///
/// 路由优先级：via["algorithm"] 显式指定 > WorkloadTuner 智能推荐 > 默认 "search"
pub(super) fn select_search_algorithm(
    user_algo: Option<&str>,
    avg_dim: usize,
    avg_k: usize,
    filter_count: usize,
    total_vectors: usize,
    tuner: &crate::storage::vector::self_learning::workload::WorkloadTuner,
) -> String {
    // 显式指定优先
    if let Some(a) = user_algo {
        return a.to_string();
    }
    // WorkloadTuner 根据工作负载特征推荐最优算法
    let profile = crate::storage::vector::self_learning::workload::WorkloadProfile {
        avg_dim,
        avg_k,
        filter_ratio: if filter_count == 0 { 0.0 } else { 0.5 },
        qps: 0.0, // 工作负载 QPS 由 SelfLearning 统计，此处简化
        total_vectors,
        read_ratio: 0.8,
    };
    let rec = tuner.recommend(&profile);
    tracing::debug!(
        algo = %rec.algorithm,
        reason = %rec.reason,
        "WorkloadTuner recommended a search algorithm"
    );
    rec.algorithm
}

/// 搜索执行分发 — 从 execute_vector_search 拆分
///
/// 按是否有过滤条件 + 算法名称分发到对应的 VectorStore 搜索方法。
/// 各 match arm 仅一行委托调用，属于路由表模式。
pub(super) fn execute_search_dispatch(
    store: &mut VectorStore,
    algorithm: &str,
    query: &[f32],
    k: usize,
    filters: &HashMap<String, Value>,
    expansion: usize,
    metric: DistanceMetric,
) -> Vec<crate::storage::vector::SearchResult> {
    if !filters.is_empty() {
        // ── 有过滤条件 ──
        match algorithm {
            "navi_x" => {
                tracing::debug!(
                    "vector search: routing to search_navi_x (VLDB 2025, NaviX adaptive filter)"
                );
                store.search_navi_x(query, k, |_id, meta_bytes| {
                    match_binary_meta(meta_bytes, filters)
                })
            }
            "adaptive" | "dabs" => {
                tracing::debug!(
                    "vector search: routing to search_adaptive_filtered (DABS + Tribase)"
                );
                store.search_adaptive_filtered(query, k, |_id, meta_bytes| {
                    match_binary_meta(meta_bytes, filters)
                })
            }
            _ => {
                // 默认过滤搜索（使用 RL 优化后的 expansion 参数）
                store.search_filtered(
                    query,
                    k,
                    |_id, meta_bytes| match_binary_meta(meta_bytes, filters),
                    expansion,
                )
            }
        }
    } else {
        // ── 无过滤条件 ──
        match algorithm {
            "adaptive" | "dabs" => {
                tracing::debug!("vector search: routing to search_adaptive (DABS + Tribase, v3.9)");
                store.search_adaptive(query, k)
            }
            "mips" => {
                tracing::debug!(
                    "vector search: routing to search_mips (Norm-Adaptive MIPS, SIGMOD 2026)"
                );
                store.search_mips(query, k)
            }
            _ => {
                // 默认：基于距离度量自动路由
                if metric == DistanceMetric::InnerProduct {
                    tracing::debug!(
                        "vector search: auto-routing to search_mips (InnerProduct metric detected)"
                    );
                    store.search_mips(query, k)
                } else {
                    // F2: 无过滤条件默认走 search_cached（SmartCache + VCache 闭环）
                    store.search_cached(query, k)
                }
            }
        }
    }
}

#[cfg(all(test, feature = "vector-search"))]
mod search_helpers_unit_tests {
    use super::*;

    #[test]
    fn value_match_str_scalar_semantics() {
        // 字符串：直等 + 存储侧带引号形态剥引号
        assert!(value_match_str("prod", &json!("prod")));
        assert!(value_match_str("\"prod\"", &json!("prod")), "去引号容错");
        assert!(!value_match_str("dev", &json!("prod")));
        // 数字：字符串数值与 JSON 数值语义相等
        assert!(value_match_str("42", &json!(42)));
        assert!(value_match_str("42.0", &json!(42.0)));
        assert!(!value_match_str("42", &json!(43)));
    }

    #[test]
    fn value_match_str_in_array_semantics() {
        let expected = json!({"$in": ["g1", "g2"]});
        assert!(value_match_str("g1", &expected));
        assert!(value_match_str("\"g2\"", &expected), "带引号也能命中 $in");
        assert!(!value_match_str("g3", &expected), "非成员拒");
        // 非 $in 对象 → false（未知操作子）
        assert!(!value_match_str("x", &json!({"$ne": "x"})));
    }

    #[test]
    fn select_search_algorithm_user_override() {
        let tuner = crate::storage::vector::self_learning::workload::WorkloadTuner::new();
        // 显式指定优先——任何负载形态下都直通
        assert_eq!(
            select_search_algorithm(Some("brute_force"), 128, 10, 0, 1000, &tuner),
            "brute_force"
        );
    }

    #[test]
    fn select_search_algorithm_tuner_fallback() {
        let tuner = crate::storage::vector::self_learning::workload::WorkloadTuner::new();
        let algo = select_search_algorithm(None, 128, 10, 0, 1000, &tuner);
        assert!(!algo.is_empty(), "调优器必出算法名: {algo}");
    }
}
