//! DiskANN 执行器 - 磁盘级向量搜索
//!
//! 适用于亿级向量场景，PQ 压缩码在内存中，原始向量在磁盘上
//! 自适应选择：>1M 向量时自动启用 DiskANN
//!
//! 实现成熟度: [Partial]

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::diskann::{DiskAnnIndex, VamanaConfig};
use crate::storage::vector::DistanceMetric;
use serde_json::json;
use std::collections::HashMap;
use std::sync::RwLock;

static DISKANN_INDICES: once_cell::sync::Lazy<RwLock<HashMap<String, DiskAnnIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

impl DsqpExecutor {
    /// 执行 DiskANN 搜索
    ///
    /// DSQP 请求格式：
    /// - vector: 查询向量
    /// - top_k: 返回数量（默认 10）
    /// - dim: 向量维度（默认 128）
    pub fn execute_diskann_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.vector.as_deref().unwrap_or(&[]);
        let top_k = req.top_k.unwrap_or(10);
        let dim = req.data.get("dim").and_then(|v| v.as_u64()).unwrap_or(128) as usize;

        if query.is_empty() {
            return Err(crate::error::PksError::ValidationError(
                "DiskAnnSearch 需要 vector 字段".into(),
            ));
        }

        {
            let mut indices = DISKANN_INDICES.write().map_err(|e| {
                crate::error::PksError::Internal(format!("获取 DiskANN 索引写锁失败: {}", e))
            })?;

            // 自动创建索引（如果不存在）
            let index = indices.entry(req.table.clone()).or_insert_with(|| {
                let config = VamanaConfig::new(dim, 64, 150, 1.2, DistanceMetric::L2);
                DiskAnnIndex::new_in_memory(config)
            });

            // 索引为空时从 VectorStore 导入数据构建 Vamana 图
            if index.is_empty() {
                self.build_diskann_from_vector_store(index, &req.table);
            }
        }

        let indices = DISKANN_INDICES.read().map_err(|e| {
            crate::error::PksError::Internal(format!("获取 DiskANN 索引读锁失败: {}", e))
        })?;
        let results = indices
            .get(&req.table)
            .map(|index| index.search(query, top_k))
            .unwrap_or_default();

        let resp_data: Vec<HashMap<String, serde_json::Value>> = results
            .iter()
            .map(|(id, dist)| {
                HashMap::from([("id".into(), json!(id)), ("distance".into(), json!(dist))])
            })
            .collect();

        let total = resp_data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("results".into(), json!(resp_data)),
                ("total_found".into(), json!(total)),
            ])],
            total: Some(total),
            operation: "diskann_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 从 VectorStore 导入向量数据构建 DiskANN 索引
    ///
    /// 在 DiskAnnSearch 索引为空时自动触发，确保搜索能返回真实结果。
    fn build_diskann_from_vector_store(&self, index: &mut DiskAnnIndex, table: &str) {
        let _index_read_guard = self.index_rebuild_lock.read();
        let stores = match self.vector_stores().read() {
            Ok(s) => s,
            Err(_) => return,
        };
        // 尝试两种 key 格式：纯表名（默认 $vector）和 table::field（多向量字段）
        let store = stores.get(table).or_else(|| {
            // 查找以 "table::" 为前缀的第一个 store
            stores
                .iter()
                .find(|(k, _)| k.starts_with(&format!("{}::", table)))
                .map(|(_, v)| v)
        });
        let store = match store {
            Some(s) => s.lock(),
            None => return,
        };
        let snapshot = store.snapshot();
        if snapshot.is_empty() {
            return;
        }
        let vectors: Vec<(u64, Vec<f32>)> = snapshot;
        tracing::info!(
            table = table,
            vectors = vectors.len(),
            "DiskANN 索引从 VectorStore 构建"
        );
        index.build(&vectors);
    }
}
