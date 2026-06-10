/// 向量检索模块 - 负责向量搜索、文本搜索、混合搜索
///
/// 职责：
/// 1. 向量相似度搜索（HNSW / 暴力扫描）
/// 2. BM25 文本检索
/// 3. 混合检索（向量 + 文本 RRF 融合）
///
/// 论文支撑：
/// - P-HNSW: Crash-Consistent HNSW (2025)
/// - Gorgeous: Data Layout for Disk-based Search (SIGMOD 2026)

use super::DsqpExecutor;
use super::VECTOR_STORES;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::vector::VectorStore;
use serde_json::{json, Value};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行向量搜索
    ///
    /// # 参数
    /// - `req`: 包含 vector（查询向量）、top_k（返回数量）、score_threshold（距离阈值）
    ///
    /// # 返回
    /// - 相似度最高的 top_k 条记录
    pub fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 验证查询向量
        let query = req
            .vector
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("VectorSearch 需要 vector 字段".into()))?;

        let k = req.top_k.unwrap_or(10);
        let threshold = req.score_threshold;

        // 2. 获取向量索引
        let stores = VECTOR_STORES
            .read()
            .map_err(|e| PksError::Internal(format!("获取向量索引失败: {}", e)))?;

        let store = match stores.get(&req.table) {
            Some(s) => s,
            None => {
                // 表没有向量索引，返回空结果
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "VectorSearch".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                });
            }
        };

        // 3. 执行搜索
        let results = store.search(query, k);

        // 4. 过滤（score_threshold）
        let data: Vec<HashMap<String, Value>> = results
            .into_iter()
            .filter(|r| threshold.map_or(true, |t| r.score <= t))
            .map(|r| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(r.id));
                row.insert("_score".into(), json!(r.score));
                if let Some(meta) = store.get_metadata(r.id) {
                    row.insert("_metadata".into(), json!(meta));
                }
                row
            })
            .collect();

        // 5. 构建响应
        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "VectorSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 执行文本搜索（BM25）
    pub fn execute_text_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // TODO: 实现 BM25 文本检索
        Ok(DsqpResponse {
            data: vec![],
            total: Some(0),
            operation: "TextSearch".into(),
            table: req.table.clone(),
            error: Some("TextSearch 尚未实现".into()),
            error_code: None,
        })
    }

    /// 执行混合搜索（向量 + 文本 RRF 融合）
    pub fn execute_hybrid_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // TODO: 实现混合检索（RRF 融合）
        Ok(DsqpResponse {
            data: vec![],
            total: Some(0),
            operation: "HybridSearch".into(),
            table: req.table.clone(),
            error: Some("HybridSearch 尚未实现".into()),
            error_code: None,
        })
    }

    /// 自动索引向量数据
    ///
    /// 如果 data 包含 "$vector" 字段，自动存入向量索引
    pub(crate) fn index_vector_if_present(
        table: &str,
        key: i64,
        data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        // 1. 检查是否包含向量字段
        let vector_val = match data.get("$vector") {
            Some(v) => v,
            None => return Ok(()),
        };

        // 2. 解析向量数据
        let vector: Vec<f32> = match vector_val.as_array() {
            Some(arr) => arr
                .iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect(),
            None => return Ok(()),
        };

        if vector.is_empty() {
            return Ok(());
        }

        // 3. 获取元数据
        let dim = vector.len();
        let meta = data
            .get("$vector_meta")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // 4. 写入向量索引
        let mut stores = VECTOR_STORES
            .write()
            .map_err(|e| PksError::Internal(format!("获取向量索引写锁失败: {}", e)))?;
        let store = stores
            .entry(table.to_string())
            .or_insert_with(|| VectorStore::new(dim));
        store.insert(key as u64, vector, meta);
        Ok(())
    }
}
