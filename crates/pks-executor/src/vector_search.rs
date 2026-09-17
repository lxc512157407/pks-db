/// 向量搜索增强模块（拆分自 vector_ops.rs）
///
/// 包含：
/// - 范围搜索（epsilon search）
/// - 近重复检测
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

impl DsqpExecutor {
    /// 范围搜索（epsilon search）
    ///
    /// 使用 `score_threshold` 作为搜索半径，
    /// 返回查询向量周围半径内所有向量。
    ///
    /// A81: 使用读锁 + 内部 Mutex，不阻塞并发向量操作。
    pub fn execute_vector_range_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.vector.as_ref().ok_or_else(|| {
            PksError::ValidationError("VectorRangeSearch requires the vector field".into())
        })?;
        let radius = req.score_threshold.ok_or_else(|| {
            PksError::ValidationError("VectorRangeSearch requires score_threshold as the search radius".into())
        })?;
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let store_arc = {
            let stores = self
                .vector_stores()
                .read()
                .map_err(|e| PksError::Internal(format!("failed to get vector index: {}", e)))?;
            match stores.get(&store_key) {
                Some(s) => Arc::clone(s),
                None => {
                    return Ok(DsqpResponse {
                        status: "success".into(),
                        data: vec![],
                        total: Some(0),
                        operation: "VectorRangeSearch".into(),
                        table: req.table.clone(),
                        error: None,
                        error_code: None,
                        ..Default::default()
                    });
                }
            }
        }; // 外层读锁在此释放

        let mut store = store_arc.lock();
        let results = store.search_radius(query, radius);
        let total = results.len() as u64;
        let data = super::vector_ops::build_search_results_public(results, None, &store);

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "VectorRangeSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 近重复检测
    ///
    /// 检查是否存在与给定向量距离小于阈值的向量。
    /// 使用 `score_threshold` 作为重复判定阈值。
    ///
    /// C4 修复（2026-06-18）：澄清并发语义。
    /// 原注释 "使用读锁 + 内部 Mutex，不阻塞并发向量操作" 误导：
    /// `store_arc.lock()` 仍然会序列化对**同一** VectorStore 的并发访问，
    /// 仅不会阻塞对**其他**表的向量操作。读锁只是允许并发**查找** store，
    /// 真正的并发安全需要将 find_near_duplicate 改为只读接口（架构级改造）。
    pub fn execute_vector_dedup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req
            .vector
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("DedupVector requires the vector field".into()))?;
        let threshold = req.score_threshold.unwrap_or(0.01);
        let _index_read_guard = self.index_rebuild_lock.read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let store_arc = {
            let stores = self
                .vector_stores()
                .read()
                .map_err(|e| PksError::Internal(format!("failed to get vector index: {}", e)))?;
            match stores.get(&store_key) {
                Some(s) => Arc::clone(s),
                None => {
                    return Ok(DsqpResponse::ok(
                        "dedup_vector",
                        &req.table,
                        vec![HashMap::from([("is_duplicate".into(), json!(false))])],
                        Some(0),
                    ));
                }
            }
        }; // 外层读锁在此释放

        let mut store = store_arc.lock();
        match store.find_near_duplicate(query, threshold) {
            Some((dup_id, dist)) => Ok(DsqpResponse::ok(
                "dedup_vector",
                &req.table,
                vec![HashMap::from([
                    ("is_duplicate".into(), json!(true)),
                    ("duplicate_id".into(), json!(dup_id)),
                    ("distance".into(), json!(dist)),
                ])],
                Some(1),
            )),
            None => Ok(DsqpResponse::ok(
                "dedup_vector",
                &req.table,
                vec![HashMap::from([("is_duplicate".into(), json!(false))])],
                Some(0),
            )),
        }
    }
}

// ────────────────── 覆盖测试（校验路径）──────────────────

#[cfg(test)]
mod vector_search_validation_tests {
    use crate::executor::DsqpExecutor;
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use crate::storage::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// 缺 vector → ValidationError
    #[test]
    fn range_search_requires_vector() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorRangeSearch,
            table: "t".into(),
            score_threshold: Some(0.5),
            data: json!({}),
            ..Default::default()
        };
        let err = exec.execute_vector_range_search(&req).unwrap_err();
        assert!(err.to_string().contains("vector"), "{err}");
    }

    /// 缺 score_threshold → ValidationError
    #[test]
    fn range_search_requires_radius() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorRangeSearch,
            table: "t".into(),
            vector: Some(vec![1.0, 0.0]),
            data: json!({}),
            ..Default::default()
        };
        let err = exec.execute_vector_range_search(&req).unwrap_err();
        assert!(err.to_string().contains("score_threshold"), "{err}");
    }
}
