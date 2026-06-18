//! 向量搜索操作模块
//!
//! 职责：
//! 1. 向量相似度搜索（HNSW / 暴力扫描）+ 元数据过滤 + 分页
//! 2. 二进制元数据匹配辅助函数
//! 3. 搜索结果构建辅助函数

use super::super::DsqpExecutor;
use super::super::{INDEX_REBUILD_LOCK, VECTOR_STORES};
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::vector::transql::{QueryFeatures, TransqlConfig, TransqlEngine};
use crate::storage::vector::VectorId;
use crate::storage::vector::{meta_lookup, DistanceMetric, VectorStore};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
// VT1: 测量真实搜索延迟，用于 RL 反馈（替代之前的 1000/reward 近似）
use std::time::Instant;

/// 全局 TransQL+ 引擎（持久化 RL 学习状态，跨请求累积优化）
static TRANSQL_ENGINE: once_cell::sync::Lazy<RwLock<TransqlEngine>> =
    once_cell::sync::Lazy::new(|| RwLock::new(TransqlEngine::new(TransqlConfig::default())));

// A77: 全局 WorkloadTuner 实例，避免每次请求重复创建
static WORKLOAD_TUNER: once_cell::sync::Lazy<
    crate::storage::vector::self_learning::workload::WorkloadTuner,
> = once_cell::sync::Lazy::new(|| {
    crate::storage::vector::self_learning::workload::WorkloadTuner::new()
});

impl DsqpExecutor {
    /// 执行向量搜索
    ///
    /// 支持三种增强功能：
    /// - `filters`: 元数据过滤（二进制 KV 匹配，无需 JSON 解析）
    /// - `pagination`: 分页（offset + limit）
    /// - `vector_field`: 多向量字段选择
    pub fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // OPT-5: 零预处理管道 — 优先使用客户端已归一化的向量，跳过服务端归一化
        //
        // 客户端提供 vector_normalized 时直接用于搜索，减少 5-10% 延迟。
        // 否则回退到原始 vector 字段（向后兼容）。
        let query = req
            .vector_normalized
            .as_ref()
            .or(req.vector.as_ref())
            .ok_or_else(|| PksError::ValidationError("VectorSearch 需要 vector 字段".into()))?;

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
        let _index_read_guard = INDEX_REBUILD_LOCK.read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        // C3 修复：搜索是只读操作，使用 read() 获取 HashMap 读锁，
        // clone Arc 后立即释放读锁，避免持有写锁阻塞并发搜索。
        let store_arc = {
            let stores = VECTOR_STORES
                .read()
                .map_err(|e| PksError::Internal(format!("获取向量索引失败: {}", e)))?;
            match stores.get(&store_key) {
                Some(s) => Arc::clone(s),
                None => {
                    return Ok(DsqpResponse {
                        status: "success".into(),
                        data: vec![],
                        total: Some(0),
                        operation: "VectorSearch".into(),
                        table: req.table.clone(),
                        error: None,
                        error_code: None,
                        ..Default::default()
                    });
                }
            }
        }; // HashMap 读锁在此释放

        let mut store = store_arc.lock();

        // ---- TranSQL+ 数据库内推理 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026) ----
        // 使用全局持久引擎，RL 反馈跨请求累积
        let mut transql = TRANSQL_ENGINE
            .write()
            .map_err(|e| PksError::Internal(format!("TransQL 引擎锁获取失败: {}", e)))?;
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

        // A12: 消费 index_needs_rebuild 标志 — 漂移检测触发真正的 HNSW 索引重建
        // 接入 rebuild_hnsw_from_vectors（铁律八：数据流通，漂移检测结果必须被消费）
        if transql.index_needs_rebuild {
            transql.index_needs_rebuild = false;
            let vectors = store.snapshot();
            let cfg = store.config();
            let dim = cfg.dim;
            let metric = cfg.metric;
            let new_hnsw = crate::storage::hnsw_persist::rebuild_hnsw_from_vectors(
                &vectors,
                dim,
                metric,
            );
            // 替换底层 HNSW 索引：丢弃旧图（含陈旧邻居/压缩状态），用全新建图接管
            let _old = std::mem::replace(&mut store.router.hnsw, new_hnsw);
            tracing::warn!(
                rebuilt_vectors = vectors.len(),
                dim,
                "A12: 漂移触发 HNSW 索引实际重建（rebuild_hnsw_from_vectors）"
            );
        }

        // 推理 2: RL 自动调参（UCB1 多臂老虎机选择最优 ef/nprobe）
        let params = transql.intent_to_params(intent);

        // 用 RL 优化后的参数执行搜索（ef_multiplier 影响搜索深度）
        // C5 修复：无过滤场景也应使用 ef_multiplier，否则 RL 调参对纯向量搜索无效。
        // 有过滤时基于过滤后候选集大小放大，无过滤时基于 k 放大（HNSW ef 参数）。
        let base = k.max(10);
        let expansion = (base as f32 * params.ef_multiplier.max(1.0)) as usize;

        // 智能路由：根据请求参数和距离度量选择最优搜索算法
        // 路由优先级：via["algorithm"] 显式指定 > WorkloadTuner 智能推荐 > 距离度量自动路由 > 默认 search
        let user_algo = req.via.get("algorithm").map(|s| s.as_str());
        let metric = store.config().metric;

        // 检查请求参数中是否指定 inner_product / ip 度量（MIPS 路径可用）
        if let Some(m) = req.via.get("metric").map(|s| s.as_str()) {
            if m == "inner_product" || m == "ip" {
                tracing::info!("MIPS path available via store.search_mips()");
            }
        }

        // 用户未显式指定算法时，使用 WorkloadTuner 根据工作负载特征推荐最优算法
        let workload_algo = if user_algo.is_none() {
            let profile = crate::storage::vector::self_learning::workload::WorkloadProfile {
                avg_dim: query.len(),
                avg_k: k,
                filter_ratio: if req.filters.is_empty() { 0.0 } else { 0.5 },
                qps: 0.0, // 工作负载 QPS 由 SelfLearning 统计，此处简化
                total_vectors: store.len(),
                read_ratio: 0.8,
            };
            let tuner = &*WORKLOAD_TUNER;
            let rec = tuner.recommend(&profile);
            tracing::debug!(
                algo = %rec.algorithm,
                reason = %rec.reason,
                "WorkloadTuner 推荐搜索算法"
            );
            Some(rec.algorithm)
        } else {
            None
        };

        // 最终使用的算法：显式指定 > WorkloadTuner 推荐
        let algorithm = user_algo
            .map(|s| s.to_string())
            .or(workload_algo)
            .unwrap_or_else(|| "search".to_string());
        let algorithm = algorithm.as_str();

        // VT1: 测量搜索阶段真实耗时（含路由、过滤、候选筛选），用于 RL 反馈
        let search_start = Instant::now();
        let results = if !req.filters.is_empty() {
            // ── 有过滤条件 ──
            let filters = &req.filters;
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
                    tracing::debug!(
                        "vector search: routing to search_adaptive (DABS + Tribase, v3.9)"
                    );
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
        };

        // 推理 3: 搜索结果重排序（在线学习权重，params.rerank_enabled 控制是否启用）
        let ranked_results: Vec<(VectorId, f32)> = if params.rerank_enabled && !results.is_empty() {
            let raw: Vec<(VectorId, f32)> = results.iter().map(|r| (r.id, r.score)).collect();
            let features_map = std::collections::HashMap::new();
            transql.rerank(&raw, &features_map)
        } else {
            results.iter().map(|r| (r.id, r.score)).collect()
        };

        let mut data = build_search_results_raw(ranked_results, req.score_threshold, &store);

        // RL 反馈：根据结果质量更新参数（recall 近似 = 有效结果数 / k）
        // M12 修复：之前用 data.len()（score_threshold 过滤 + 分页后的数量），
        // 会低估真实召回率，导致 RL 在 score_threshold 较高时错误判定 ef 不足。
        // 现在用 results.len()（搜索阶段返回的原始候选数）计算 recall。
        let recall = (results.len() as f32 / k as f32).min(1.0);
        // VT1: 用真实测量的搜索耗时替代之前 1000/reward 的近似值
        let latency_us = search_start.elapsed().as_micros() as u64;
        // A17: 传入真实的 dim/k/total_vectors/has_filter/filter_count
        transql.feedback_params(
            intent,
            recall,
            query.len(),
            k,
            store.len(),
            !req.filters.is_empty(),
            req.filters.len(),
            latency_us,
        );

        // F2: VCache 阈值反馈 — recall > 0.8 表示结果质量好，降低阈值（更宽松）
        let _ = store.feedback_cache(recall > 0.8);

        // A78: 在分页前记录 total（分页后不应改变总匹配数）
        let total = data.len() as u64;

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

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "VectorSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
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
fn value_match_str(actual: &str, expected: &Value) -> bool {
    match expected {
        Value::String(s) => actual == s,
        Value::Number(n) => {
            if let Ok(f) = actual.parse::<f64>() {
                if let Some(en) = n.as_f64() {
                    return (f - en).abs() < f64::EPSILON;
                }
            }
            actual == n.to_string()
        }
        Value::Bool(b) => actual == b.to_string(),
        _ => actual == expected,
    }
}

/// 构建向量搜索结果（接口层：二进制 → JSON）
fn build_search_results(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results
        .into_iter()
        .filter(|r| threshold.is_none_or(|t| r.score <= t))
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
fn build_search_results_raw(
    results: Vec<(crate::storage::vector::VectorId, f32)>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results
        .into_iter()
        .filter(|(_, score)| threshold.is_none_or(|t| *score <= t))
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
