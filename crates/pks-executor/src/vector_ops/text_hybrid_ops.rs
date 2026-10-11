//! 文本与混合检索模块
//!
//! 职责：
//! 1. BM25 文本检索（TextSearch）
//! 2. 混合检索（向量 + 文本 RRF 融合，HybridSearch）
//!
//! 实现成熟度: [Full]
//! - 当前这是生产 DSQP HybridSearch 路径，直接读取 executor 内部 BM25/VectorStore 索引。
//! - storage/bm25/hybrid.rs 是 BM25 组件级备用实现，仅用于 bench/tests。
//! - Plan 8 Phase 2 会统一两处实现，避免长期重复维护。
//! - 边界/错误路径/正常路径/top_k/rrf_k 覆盖见 tests/text_hybrid_boundary_tests.rs

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::bm25::{RrfParams, reciprocal_rank_fusion};
use pks_common::value::CompactValue;
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行文本搜索（BM25）
    pub fn execute_text_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req
            .query_text
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("TextSearch requires the query_text field".into()))?;
        let k = req.top_k.unwrap_or(10);
        let _index_read_guard = self.index_rebuild_lock().read();

        // B31: BM25 搜索为只读语义，改用读锁允许并发文本搜索
        let indexes = self
            .text_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire text-index read lock: {}", e)))?;
        let idx = match indexes.get(&req.table) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "TextSearch".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                });
            }
        };

        let results = idx.search(query, k);
        let data: Vec<HashMap<String, Value>> = results
            .into_iter()
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            })
            .collect();
        let total = data.len() as u64;

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "TextSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 执行混合搜索（向量 + 文本 RRF 融合）
    ///
    /// 智能降级策略（AI 原生最佳实践）：
    /// 1. 用户提供 vector → 完整混合搜索（BM25 + HNSW）
    /// 2. 用户未提供 vector → 自动用 AutoEmbed 从 query_text 生成向量
    /// 3. AutoEmbed 也失败 → 降级到纯 BM25 搜索
    ///
    /// 响应中 `search_mode` 字段告诉用户实际使用了什么策略：
    /// - "hybrid": 完整混合搜索
    /// - "hybrid_auto_embed": 自动生成向量后混合搜索
    /// - "text_only_fallback": 降级到纯 BM25
    pub fn execute_hybrid_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query_text = req
            .query_text
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("HybridSearch requires the query_text field".into()))?;
        let k = req.top_k.unwrap_or(10);
        let rrf_k = req.rrf_k.unwrap_or(60);
        let _index_read_guard = self.index_rebuild_lock().read();

        // plan61 §四.1：limit-aware 预算分配——按 k 分档两路不对称预算
        //（小 k 加密候选保双命中 / 大 k 绝对增量防倍数浪费），替代固定 k*3。
        let (sparse_budget, dense_budget) = crate::hybrid_search::per_way_budgets(k);
        let sparse = self.bm25_search(&req.table, query_text, sparse_budget)?;
        let (query_vector, search_mode) = self.resolve_query_vector(req, query_text)?;
        let dense = self.dense_search(&req.table, req.vector_field.as_deref(), &query_vector, dense_budget)?;

        let fused = reciprocal_rank_fusion(
            &sparse,
            &dense,
            &RrfParams {
                k: rrf_k,
                ..Default::default()
            },
        );
        let mut data: Vec<HashMap<String, Value>> = fused
            .into_iter()
            .take(k)
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            })
            .collect();
        // AI 原生：with_vector 精确回读 —— 从耐久行 system_values 取原向量逐位回带。
        if req.with_vector {
            for row in data.iter_mut() {
                if let Some(id) = row.get("_id").and_then(|v| v.as_i64()) {
                    if let Ok(Some(r)) = self.storage.get(&req.table, id) {
                        if let Some(CompactValue::Vector(v)) = r.system_values.get("$vector") {
                            row.insert(
                                "$vector".into(),
                                json!(v.iter().map(|x| *x as f64).collect::<Vec<f64>>()),
                            );
                        }
                    }
                }
            }
        }
        let total = data.len() as u64;

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "HybridSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            search_mode: Some(search_mode.to_string()),
            ..Default::default()
        })
    }

    fn bm25_search(&self, table: &str, query_text: &str, budget: usize) -> PksResult<Vec<(u64, f32)>> {
        let indexes = self
            .text_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire text-index read lock: {}", e)))?;
        Ok(match indexes.get(table) {
            Some(idx) => idx.search(query_text, budget),
            None => vec![],
        })
    }

    // query_text 仅 ai-native 档消费（AutoEmbed 回退）；非 ai-native 档纯 BM25 不用文本
    #[cfg_attr(not(feature = "ai-native"), allow(unused_variables))]
    fn resolve_query_vector<'a>(
        &self,
        req: &'a DsqpRequest,
        query_text: &str,
    ) -> PksResult<(Option<Vec<f32>>, &'a str)> {
        if let Some(v) = req.vector.as_ref() {
            return Ok((Some(v.clone()), "hybrid"));
        }

        // 自动嵌入回退仅 ai-native 档可用（AutoEmbedManager 字段 cfg 降级为 ()）；
        // 非 ai-native 档无自动嵌入能力，直接走纯 BM25（与 root 时代
        // vector-search+fulltext 双门在 default 掩护下的行为显式对齐）
        #[cfg(feature = "ai-native")]
        {
            match self.embed_manager().read() {
                Ok(mgr) if mgr.is_enabled() => match mgr.try_embed(query_text) {
                    Ok(embedding) => {
                        tracing::info!(
                            "HybridSearch: no vector provided by user; auto-generated via AutoEmbed({})",
                            mgr.provider_name()
                        );
                        return Ok((Some(embedding), "hybrid_auto_embed"));
                    }
                    Err(e) => {
                        tracing::warn!("HybridSearch: AutoEmbed failed to generate vector ({}); degrading to pure BM25", e);
                        return Ok((None, "text_only_fallback"));
                    }
                },
                _ => {
                    tracing::info!("HybridSearch: AutoEmbed not enabled; degrading to pure BM25");
                }
            }
        }
        Ok((None, "text_only_fallback"))
    }

    fn dense_search(
        &self,
        table: &str,
        field: Option<&str>,
        query_vector: &Option<Vec<f32>>,
        budget: usize,
    ) -> PksResult<Vec<(u64, f32)>> {
        match query_vector {
            Some(vector) => {
                let stores = self
                    .vector_stores()
                    .read()
                    .map_err(|e| PksError::Internal(format!("failed to acquire vector-index read lock: {}", e)))?;
                // 🟡-18.14 修复：原用裸表名 `table` 查找 store，与 execute_vector_search
                //（用 `vector_store_key(table, field)` 复合键）不一致——命名向量字段
                //（field != None/$vector）对 HybridSearch 不可见，静默返回空 dense 结果。
                let store_key = Self::vector_store_key(table, field);
                Ok(match stores.get(&store_key) {
                    Some(store) => store
                        .lock()
                        .search(vector, budget)
                        .into_iter()
                        .map(|r| (r.id, r.score))
                        .collect(),
                    None => vec![],
                })
            }
            None => Ok(vec![]),
        }
    }
}

// plan41.1 P0 批次C：入参守卫 + 无索引降级路径 + search_mode 三态分流
#[cfg(test)]
#[path = "text_hybrid_cov_tests.rs"]
mod text_hybrid_cov_tests;
