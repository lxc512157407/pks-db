//! 空间索引 DSQP 操作处理器
//!
//! 实现 SpatialBuildIndex / SpatialSearch / SpatialKnn 三个算子。
//!
//! DSQP 请求格式：
//! ```json
//! // 构建索引
//! {"operation": "spatial_build_index", "table": "pois", "column": "location"}
//!
//! // 窗口查询
//! {"operation": "spatial_search", "table": "pois", "column": "location",
//!  "data": {"bbox": [116.3, 39.8, 116.5, 40.0]}}
//!
//! // KNN
//! {"operation": "spatial_knn", "table": "pois", "column": "location",
//!  "data": {"point": [116.4, 39.9]}, "top_k": 5}
//! ```

use crate::error::{PksError, PksResult};
use crate::plugin::RTreeIndexPlugin;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::columnar_store::ColumnValue;
use crate::storage::rtree::geom::Mbr;
use crate::storage::rtree::types::{RTreeConfig, RTreeIndex};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// 构建 R-Tree 索引键名
fn index_key(table: &str, column: &str) -> String {
    format!("{}::{}", table, column)
}

/// 从请求解析 column 字段
fn parse_column(req: &DsqpRequest) -> PksResult<&str> {
    req.column
        .as_deref()
        .ok_or_else(|| PksError::ValidationError("the column field must not be empty".into()))
}

/// 从请求解析 [f64; N] 数组
fn parse_f64_array(
    data: &serde_json::Map<String, Value>,
    key: &str,
    n: usize,
) -> PksResult<Vec<f64>> {
    let arr = data.get(key).and_then(|v| v.as_array()).ok_or_else(|| {
        PksError::ValidationError(format!("data.{} must be a numeric array of length {}", key, n))
    })?;
    if arr.len() != n {
        return Err(PksError::ValidationError(format!(
            "data.{} must be an array of {} elements, got {}",
            key,
            n,
            arr.len()
        )));
    }
    arr.iter()
        .enumerate()
        .map(|(i, v)| {
            v.as_f64()
                .ok_or_else(|| PksError::ValidationError(format!("data.{}[{}] must be numeric", key, i)))
        })
        .collect()
}

/// 构建 R-Tree 索引
pub fn execute_spatial_build_index(
    executor: &crate::executor::DsqpExecutor,
    req: &DsqpRequest,
) -> PksResult<DsqpResponse> {
    let col_name = parse_column(req)?;
    let key = index_key(&req.table, col_name);

    // 1. 从列存表提取列数据
    let (points, rects, row_ids) = extract_spatial_column(executor, &req.table, col_name)?;

    // 2. 构建 R-Tree
    let tree = if !points.is_empty() {
        RTreeIndex::build_from_points(&points, &row_ids, RTreeConfig::default())
    } else if !rects.is_empty() {
        RTreeIndex::build_from_rects(&rects, &row_ids, RTreeConfig::default())
    } else {
        return Err(PksError::ValidationError(format!(
            "column {}.{} is not of Point/Rect type, or is empty",
            req.table, col_name
        )));
    };

    let node_count = tree.node_count();
    let height = tree.height();
    let item_count = tree.len();

    // 3. 缓存索引实例（类型擦除）
    {
        let mut built = executor
            .built_indices
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire built_indices write lock: {}", e)))?;
        built.insert(key.clone(), Box::new(tree));
    }

    // 4. 确保 RTreeIndexPlugin 已注册（幂等）
    {
        let mut plugins = executor
            .index_plugins
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index_plugins write lock: {}", e)))?;
        plugins
            .entry("rtree".to_string())
            .or_insert_with(|| Arc::new(RTreeIndexPlugin::new_default()));
    }

    Ok(DsqpResponse {
        status: "success".into(),
        operation: "spatial_build_index".into(),
        table: req.table.clone(),
        data: vec![{
            let mut m = HashMap::new();
            m.insert("index_key".into(), json!(key));
            m.insert("item_count".into(), json!(item_count));
            m.insert("node_count".into(), json!(node_count));
            m.insert("height".into(), json!(height));
            m
        }],
        total: Some(1),
        error: None,
        error_code: None,
        ..Default::default()
    })
}

/// 空间窗口查询
pub fn execute_spatial_search(
    executor: &crate::executor::DsqpExecutor,
    req: &DsqpRequest,
) -> PksResult<DsqpResponse> {
    let col_name = parse_column(req)?;
    let key = index_key(&req.table, col_name);

    // 1. 解析 bbox
    let data_obj = req
        .data
        .as_object()
        .ok_or_else(|| PksError::ValidationError("data must be a JSON object".into()))?;
    let bbox = parse_f64_array(data_obj, "bbox", 4)?;
    // parse_f64_array 已校验长度恒为 4，get 防御性访问
    let bbox_arr: [f64; 4] = std::array::from_fn(|i| bbox.get(i).copied().unwrap_or(0.0));

    // 2. 在 guard 作用域内完成查询（避免返回引用跨越 RwLockReadGuard）
    let hits: Vec<u64> = {
        let built = executor
            .built_indices
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire built_indices read lock: {}", e)))?;
        let any = built.get(&key).ok_or_else(|| {
            PksError::ValidationError(format!("index {} not built; call spatial_build_index first", key))
        })?;
        let tree = any
            .downcast_ref::<RTreeIndex>()
            .ok_or_else(|| PksError::Internal("index type mismatch, expected RTreeIndex".into()))?;
        let mbr = Mbr::from_rect(bbox_arr);
        tree.search_window(&mbr)
    };

    // 3. 返回结果（含原始数据）
    let rows = fetch_rows_by_ids(executor, &req.table, &hits)?;

    Ok(DsqpResponse {
        status: "success".into(),
        operation: "spatial_search".into(),
        table: req.table.clone(),
        data: rows,
        total: Some(hits.len() as u64),
        error: None,
        error_code: None,
        ..Default::default()
    })
}

/// 空间 KNN 查询
pub fn execute_spatial_knn(
    executor: &crate::executor::DsqpExecutor,
    req: &DsqpRequest,
) -> PksResult<DsqpResponse> {
    let col_name = parse_column(req)?;
    let key = index_key(&req.table, col_name);

    // 1. 解析 point 和 top_k
    let data_obj = req
        .data
        .as_object()
        .ok_or_else(|| PksError::ValidationError("data must be a JSON object".into()))?;
    let point = parse_f64_array(data_obj, "point", 2)?;
    let top_k = req.top_k.unwrap_or(10).min(1000);

    // 2. 在 guard 作用域内完成查询
    let hits: Vec<(u64, f64)> = {
        let built = executor
            .built_indices
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire built_indices read lock: {}", e)))?;
        let any = built.get(&key).ok_or_else(|| {
            PksError::ValidationError(format!("index {} not built; call spatial_build_index first", key))
        })?;
        let tree = any
            .downcast_ref::<RTreeIndex>()
            .ok_or_else(|| PksError::Internal("index type mismatch, expected RTreeIndex".into()))?;
        // parse_f64_array 已校验长度恒为 2，get 防御性访问
        let px = point.first().copied().unwrap_or(0.0) as f32;
        let py = point.get(1).copied().unwrap_or(0.0) as f32;
        tree.search_knn([px, py], top_k)
    };

    // 3. 返回结果（带距离）
    let row_ids: Vec<u64> = hits.iter().map(|(id, _)| *id).collect();
    let mut rows = fetch_rows_by_ids(executor, &req.table, &row_ids)?;
    let hit_map: HashMap<u64, f64> = hits.into_iter().collect();
    for row in &mut rows {
        if let Some(rowid) = row.get("_rowid").and_then(|v| v.as_u64())
            && let Some(dist) = hit_map.get(&rowid)
        {
            row.insert("_distance".into(), json!(dist));
        }
    }
    let total = rows.len() as u64;

    Ok(DsqpResponse {
        status: "success".into(),
        operation: "spatial_knn".into(),
        table: req.table.clone(),
        data: rows,
        total: Some(total),
        error: None,
        error_code: None,
        ..Default::default()
    })
}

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

// ── 辅助函数 ──────────────────────────────────────────────

/// 从列存表提取 Point/Rect 列数据
/// 返回三元组 (points, rects, row_ids) 即空间索引的装配契约。
#[allow(clippy::type_complexity)]
fn extract_spatial_column(
    executor: &crate::executor::DsqpExecutor,
    table: &str,
    col_name: &str,
) -> PksResult<(Vec<[f64; 2]>, Vec<[f64; 4]>, Vec<u64>)> {
    let tables = executor
        .columnar_tables()
        .read()
        .map_err(|e| PksError::Internal(format!("failed to get columnar manager: {}", e)))?;
    let table_ref = tables
        .get_table(table)
        .ok_or_else(|| PksError::ValidationError(format!("columnar table {} not found", table)))?;

    let values = table_ref.scan_column(col_name);
    if values.is_empty() {
        return Err(PksError::ValidationError(format!(
            "column {}.{} is empty or does not exist",
            table, col_name
        )));
    }

    let mut points = Vec::new();
    let mut rects = Vec::new();
    let mut row_ids = Vec::new();

    for (i, val) in values.into_iter().enumerate() {
        match val {
            ColumnValue::Point(x, y) => {
                points.push([x, y]);
                row_ids.push(i as u64);
            }
            ColumnValue::Rect(xmin, ymin, xmax, ymax) => {
                rects.push([xmin, ymin, xmax, ymax]);
                row_ids.push(i as u64);
            }
            _ => {
                return Err(PksError::ValidationError(format!(
                    "column {}.{} is not of Point/Rect type (row {})",
                    table, col_name, i
                )));
            }
        }
    }

    Ok((points, rects, row_ids))
}

/// 根据 rowid 列表从列存表抓取完整行数据
fn fetch_rows_by_ids(
    executor: &crate::executor::DsqpExecutor,
    table: &str,
    row_ids: &[u64],
) -> PksResult<Vec<HashMap<String, Value>>> {
    if row_ids.is_empty() {
        return Ok(Vec::new());
    }
    let tables = executor
        .columnar_tables()
        .read()
        .map_err(|e| PksError::Internal(format!("failed to get columnar manager: {}", e)))?;
    let table_ref = tables
        .get_table(table)
        .ok_or_else(|| PksError::ValidationError(format!("columnar table {} not found", table)))?;

    let mut result = Vec::with_capacity(row_ids.len());
    for &rowid in row_ids {
        let mut row = HashMap::new();
        row.insert("_rowid".into(), json!(rowid));
        if let Some(row_data) = table_ref.get_row(rowid as usize) {
            for (k, v) in row_data {
                row.insert(k, column_value_to_json(&v));
            }
        }
        result.push(row);
    }

    Ok(result)
}

/// ColumnValue → JSON
fn column_value_to_json(val: &ColumnValue) -> Value {
    match val {
        ColumnValue::Point(x, y) => json!([x, y]),
        ColumnValue::Rect(a, b, c, d) => json!([a, b, c, d]),
        ColumnValue::I32(v) => json!(v),
        ColumnValue::I64(v) => json!(v),
        ColumnValue::F32(v) => json!(v),
        ColumnValue::F64(v) => json!(v),
        ColumnValue::Str(s) => json!(s),
        ColumnValue::Bool(b) => json!(b),
        other => json!(format!("{:?}", other)),
    }
}
