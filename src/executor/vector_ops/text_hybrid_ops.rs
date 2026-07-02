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
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行文本搜索（BM25）
    pub fn execute_text_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req
            .query_text
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("TextSearch 需要 query_text 字段".into()))?;
        let k = req.top_k.unwrap_or(10);
        let _index_read_guard = self.index_rebuild_lock().read();

        // B31: BM25 搜索为只读语义，改用读锁允许并发文本搜索
        let indexes = self
            .text_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("获取文本索引读锁失败: {}", e)))?;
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
    pub fn execute_hybrid_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query_text = req
            .query_text
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("HybridSearch 需要 query_text 字段".into()))?;
        let query_vector = req
            .vector
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("HybridSearch 需要 vector 字段".into()))?;
        let k = req.top_k.unwrap_or(10);
        let rrf_k = req.rrf_k.unwrap_or(60);
        let _index_read_guard = self.index_rebuild_lock().read();

        // BM25 稀疏检索
        // B32: TextPostingIndex.search 现已 &self，使用读锁避免阻塞并发文本检索
        let sparse = {
            let indexes = self
                .text_indexes()
                .read()
                .map_err(|e| PksError::Internal(format!("获取文本索引读锁失败: {}", e)))?;
            match indexes.get(&req.table) {
                Some(idx) => idx.search(query_text, k * 3),
                None => vec![],
            }
        };

        // HNSW 稠密检索
        let dense: Vec<(u64, f32)> = {
            let stores = self
                .vector_stores()
                .read()
                .map_err(|e| PksError::Internal(format!("获取向量索引读锁失败: {}", e)))?;
            match stores.get(&req.table) {
                Some(store) => store
                    .lock()
                    .search(query_vector, k * 3)
                    .into_iter()
                    .map(|r| (r.id, r.score))
                    .collect(),
                None => vec![],
            }
        };

        // RRF 融合
        let fused = reciprocal_rank_fusion(
            &sparse,
            &dense,
            &RrfParams {
                k: rrf_k,
                ..Default::default()
            },
        );
        let data: Vec<HashMap<String, Value>> = fused
            .into_iter()
            .take(k)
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
            operation: "HybridSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
