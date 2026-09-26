//! 空间索引持久化算子（自 ops.rs 1:1 下沉）：SpatialPersist（.pksr 存取）。

use crate::error::{PksError, PksResult};
use crate::plugin::RTreeIndexPlugin;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::columnar_store::ColumnValue;
use crate::storage::rtree::geom::Mbr;
use crate::storage::rtree::types::{RTreeConfig, RTreeIndex};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use super::ops::{extract_spatial_column, fetch_rows_by_ids, index_key, parse_column};

/// 持久化 R-Tree 索引到 .pksr 文件
///
/// DSQP 请求格式：
/// ```json
/// {"operation": "spatial_persist", "table": "pois", "column": "location",
///  "data": {"path": "/data/indices/pois_location.pksr"}}
/// ```
///
/// 将内存中的 R-Tree 索引序列化为 .pksr 二进制文件。
/// 用于 checkpoint、冷热分层迁移、跨会话复用。
pub fn execute_spatial_persist(
    executor: &crate::executor::DsqpExecutor,
    req: &DsqpRequest,
) -> PksResult<DsqpResponse> {
    let col_name = parse_column(req)?;
    let key = index_key(&req.table, col_name);

    // 1. 解析目标路径
    let data_obj = req
        .data
        .as_object()
        .ok_or_else(|| PksError::ValidationError("data must be a JSON object".into()))?;
    let path_str = data_obj
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| PksError::ValidationError("data.path must be a string (target .pksr file path)".into()))?;
    let path = std::path::Path::new(path_str);

    // 2. 获取索引并序列化
    let (node_count, height, item_count) = {
        let built = executor
            .built_indices
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire built_indices read lock: {}", e)))?;
        let any = built.get(&key).ok_or_else(|| {
            PksError::ValidationError(format!(
                "index {} not built; call spatial_build_index first",
                key
            ))
        })?;
        let tree = any
            .downcast_ref::<RTreeIndex>()
            .ok_or_else(|| PksError::Internal("index type mismatch, expected RTreeIndex".into()))?;
        let stats = (tree.node_count(), tree.height(), tree.len());
        tree.save_to_path(path).map_err(PksError::StorageError)?;
        stats
    };

    let mut row = HashMap::new();
    row.insert("path".into(), json!(path_str));
    row.insert("node_count".into(), json!(node_count));
    row.insert("height".into(), json!(height));
    row.insert("item_count".into(), json!(item_count));

    Ok(DsqpResponse {
        status: "success".into(),
        operation: "spatial_persist".into(),
        table: req.table.clone(),
        data: vec![row],
        total: Some(item_count as u64),
        error: None,
        error_code: None,
        ..Default::default()
    })
}
