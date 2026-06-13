/// 向量搜索操作模块
///
/// 职责：
/// 1. 向量相似度搜索（HNSW / 暴力扫描）+ 元数据过滤 + 分页
/// 2. 二进制元数据匹配辅助函数
/// 3. 搜索结果构建辅助函数

use super::super::DsqpExecutor;
use super::super::VECTOR_STORES;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::vector::{VectorStore, meta_lookup};
use crate::storage::vector::transql::{TransqlEngine, TransqlConfig, QueryFeatures};
use crate::storage::vector::VectorId;
use serde_json::{json, Value};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行向量搜索
    ///
    /// 支持三种增强功能：
    /// - `filters`: 元数据过滤（二进制 KV 匹配，无需 JSON 解析）
    /// - `pagination`: 分页（offset + limit）
    /// - `vector_field`: 多向量字段选择
    pub fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.vector.as_ref().ok_or_else(|| {
            PksError::ValidationError("VectorSearch 需要 vector 字段".into())
        })?;

        // §10.3.3: 向量维度上限检查
        const MAX_VECTOR_DIM: usize = 4096;
        if query.len() > MAX_VECTOR_DIM {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "VectorSearch".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "向量维度 {} 超过上限 {}",
                    query.len(),
                    MAX_VECTOR_DIM
                )),
                error_code: Some(crate::protocol::DsqpErrorCode::VectorDimLimit),
                retryable: Some(false),
                ..Default::default()
            });
        }

        let k = req.top_k.unwrap_or(10);
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let mut stores = VECTOR_STORES
            .write()
            .map_err(|e| PksError::Internal(format!("获取向量索引失败: {}", e)))?;

        let store = match stores.get_mut(&store_key) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![], total: Some(0),
                    operation: "VectorSearch".into(), table: req.table.clone(),
                    error: None, error_code: None,
                    ..Default::default()
                });
            }
        };

        // ---- TranSQL+ 数据库内推理 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026) ----
        let mut transql = TransqlEngine::new(TransqlConfig::default());
        let query_norm = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        let features = QueryFeatures {
            query_norm,
            filter_count: req.filters.len(),
            top_k: k,
            dataset_size: store.len(),
            dimensions: query.len(),
        };

        // 推理 1: 查询意图分类（在线学习 softmax 分类器）
        let intent = transql.classify_query(&features);

        // 推理 2: RL 自动调参（UCB1 多臂老虎机选择最优 ef/nprobe）
        let params = transql.intent_to_params(intent);

        // 用 RL 优化后的参数执行搜索（ef_multiplier 影响搜索深度）
        let expansion = if !req.filters.is_empty() {
            let base = k.max(10);
            (base as f32 * params.ef_multiplier.max(1.0)) as usize
        } else {
            k
        };

        // 执行搜索（使用 RL 优化后的 expansion 参数）
        let results = if !req.filters.is_empty() {
            let filters = &req.filters;
            store.search_filtered(query, k, |_id, meta_bytes| {
                match_binary_meta(meta_bytes, filters)
            }, expansion)
        } else {
            store.search(query, k)
        };

        // 推理 3: 搜索结果重排序（在线学习权重，params.rerank_enabled 控制是否启用）
        let ranked_results: Vec<(VectorId, f32)> = if params.rerank_enabled && !results.is_empty() {
            let raw: Vec<(VectorId, f32)> = results.iter().map(|r| (r.id, r.score)).collect();
            let features_map = std::collections::HashMap::new();
            transql.rerank(&raw, &features_map)
        } else {
            results.iter().map(|r| (r.id, r.score)).collect()
        };

        let mut data = build_search_results_raw(ranked_results, req.score_threshold, store);

        // RL 反馈：根据结果质量更新参数（recall 近似 = 有效结果数 / k）
        let recall = (data.len() as f32 / k as f32).min(1.0);
        transql.feedback_params(intent, recall);

        // 分页处理
        if let Some(ref pag) = req.pagination {
            let offset = pag.offset as usize;
            let limit = pag.limit as usize;
            if offset < data.len() {
                data = data[offset..].to_vec();
                data.truncate(limit);
            } else {
                data.clear();
            }
        }

        let total = data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data, total: Some(total),
            operation: "VectorSearch".into(), table: req.table.clone(),
            error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 构造向量存储的复合键
    pub(crate) fn vector_store_key(table: &str, field: Option<&str>) -> String {
        match field {
            None | Some("$vector") => table.to_string(),
            Some(f) => format!("{}::{}", table, f),
        }
    }
}

// ========================================================================
// 独立辅助函数（不属于 impl 块）
// ========================================================================

/// 二进制元数据匹配
///
/// 直接在二进制 KV 中查找，无需 JSON 解析。
/// filters 中的每个 key-value 必须在二进制元数据中存在且值相等。
fn match_binary_meta(meta_bytes: &[u8], filters: &HashMap<String, Value>) -> bool {
    if meta_bytes.is_empty() { return false; }
    for (key, expected) in filters {
        let key_bytes = key.as_bytes();
        let actual = match meta_lookup(meta_bytes, key_bytes) {
            Some(v) => v,
            None => return false,
        };
        let actual_str = std::str::from_utf8(actual).unwrap_or("");
        if !value_match_str(actual_str, expected) { return false; }
    }
    true
}

/// 值匹配：二进制值（字符串形式）vs JSON Value
fn value_match_str(actual: &str, expected: &Value) -> bool {
    match expected {
        Value::String(s) => actual == s,
        Value::Number(n) => {
            if let Ok(f) = actual.parse::<f64>() {
                if let Some(en) = n.as_f64() { return (f - en).abs() < f64::EPSILON; }
            }
            actual == &n.to_string()
        }
        Value::Bool(b) => actual == &b.to_string(),
        _ => actual == &expected.to_string(),
    }
}

/// 构建向量搜索结果（接口层：二进制 → JSON）
fn build_search_results(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results.into_iter()
        .filter(|r| threshold.map_or(true, |t| r.score <= t))
        .map(|r| {
            let mut row = HashMap::new();
            row.insert("_id".into(), json!(r.id));
            row.insert("_score".into(), json!(r.score));
            if let Some(meta) = store.get_metadata(r.id) {
                row.insert("_metadata".into(), json!(meta));
            }
            row
        }).collect()
}

/// TranSQL+ 重排序后的结果构建（接受 (VectorId, f32) 元组）
fn build_search_results_raw(
    results: Vec<(crate::storage::vector::VectorId, f32)>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results.into_iter()
        .filter(|(_, score)| threshold.map_or(true, |t| *score <= t))
        .map(|(id, score)| {
            let mut row = HashMap::new();
            row.insert("_id".into(), json!(id));
            row.insert("_score".into(), json!(score));
            if let Some(meta) = store.get_metadata(id) {
                row.insert("_metadata".into(), json!(meta));
            }
            row
        }).collect()
}

/// 构建向量搜索结果（公共接口，供 vector_search 模块使用）
pub(crate) fn build_search_results_public(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    build_search_results(results, threshold, store)
}
