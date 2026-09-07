/// paper_ops 辅助函数 — 参数解析 + 响应构建
///
/// 从 paper_ops.rs 拆分，降低单文件行数。
#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use crate::protocol::{DsqpErrorCode, DsqpResponse};
#[cfg(feature = "vector-search")]
use crate::protocol::DsqpRequest;
#[cfg(feature = "vector-search")]
use crate::storage::vector::VectorStore;

#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use serde_json::json;
#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use std::collections::HashMap;

// ── 批量搜索辅助 ──────────────────────────────────────────────────

/// 从请求中解析批量向量搜索参数（queries 向量列表和 k 值）
#[cfg(feature = "vector-search")]
pub(super) fn parse_batch_search_params(req: &DsqpRequest) -> (Vec<Vec<f32>>, usize) {
    let queries: Vec<Vec<f32>> = req
        .data_map()
        .get("queries")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let k = req
        .data_map()
        .get("k")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as usize;
    (queries, k)
}

/// 对每条查询向量执行搜索，收集全部结果行
/// 使用 batch_search 走 GustANN 分区调度 + GPU 批量计算，而非串行逐条
#[cfg(feature = "vector-search")]
pub(super) fn collect_batch_search_results(
    store: &mut VectorStore,
    queries: &[Vec<f32>],
    k: usize,
) -> Vec<HashMap<String, serde_json::Value>> {
    let batch_results = store.batch_search(queries, k);
    batch_results
        .into_iter()
        .map(|hits| {
            let mut row = HashMap::new();
            row.insert(
                "results".into(),
                json!(
                    hits.into_iter()
                        .map(|r| json!({"id": r.id, "distance": r.score}))
                        .collect::<Vec<_>>()
                ),
            );
            row
        })
        .collect()
}

/// 构建向量存储未找到时的错误响应
#[cfg(feature = "vector-search")]
pub(super) fn batch_search_store_not_found(table: &str) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![],
        total: Some(0),
        operation: "batch_vector_search".into(),
        table: table.to_string(),
        error: Some("vector store not found".into()),
        error_code: Some(DsqpErrorCode::TableNotFound),
        ..Default::default()
    }
}

// ── 物化视图辅助 ──────────────────────────────────────────────────

/// 解析并验证创建视图请求参数（view_name 和 view_type）
#[cfg(feature = "mat-view")]
pub(super) fn parse_create_view_params(
    data: &HashMap<String, serde_json::Value>,
) -> Option<(String, String)> {
    let view_name = data
        .get("view_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if view_name.is_empty() {
        return None;
    }
    let view_type_str = data
        .get("view_type")
        .and_then(|v| v.as_str())
        .unwrap_or("projection")
        .to_string();
    Some((view_name, view_type_str))
}

/// 构建视图参数校验失败响应
#[cfg(feature = "mat-view")]
pub(super) fn invalid_view_response(table: &str, error: String) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![],
        total: Some(0),
        operation: "create_view".into(),
        table: table.to_string(),
        error: Some(error),
        error_code: Some(DsqpErrorCode::InvalidRequest),
        ..Default::default()
    }
}

/// 解析聚合视图参数
#[cfg(feature = "mat-view")]
fn parse_aggregate_view_type(
    data: &HashMap<String, serde_json::Value>,
) -> crate::storage::materialized_view::ViewType {
    use crate::storage::materialized_view::{AggFn, ViewType};
    let field = data
        .get("field")
        .and_then(|v| v.as_str())
        .unwrap_or("id")
        .to_string();
    let function = match data
        .get("function")
        .and_then(|v| v.as_str())
        .unwrap_or("count")
    {
        "sum" => AggFn::Sum,
        "avg" => AggFn::Avg,
        _ => AggFn::Count,
    };
    ViewType::Aggregate { field, function }
}

/// 解析视图类型参数并构造 ViewType
#[cfg(feature = "mat-view")]
pub(super) fn parse_view_type(
    data: &HashMap<String, serde_json::Value>,
) -> Option<crate::storage::materialized_view::ViewType> {
    use crate::storage::materialized_view::ViewType;
    let vt_str = data
        .get("view_type")
        .and_then(|v| v.as_str())
        .unwrap_or("projection");
    match vt_str {
        "projection" => {
            let fields: Vec<String> = data
                .get("fields")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Some(ViewType::Projection { fields })
        }
        "filter" => {
            let condition: HashMap<String, serde_json::Value> = data
                .get("condition")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Some(ViewType::Filter { condition })
        }
        "aggregate" => Some(parse_aggregate_view_type(data)),
        _ => None,
    }
}

/// 构建视图创建成功响应
#[cfg(feature = "mat-view")]
pub(super) fn build_view_created_response(
    view_name: &str,
    view_type_str: &str,
    table: &str,
) -> DsqpResponse {
    let mut result = HashMap::new();
    result.insert("view_name".into(), json!(view_name));
    result.insert("view_type".into(), json!(view_type_str));
    result.insert("status".into(), json!("created"));
    DsqpResponse {
        status: "success".into(),
        data: vec![result],
        total: Some(1),
        operation: "create_view".into(),
        table: table.to_string(),
        error: None,
        error_code: None,
        ..Default::default()
    }
}

/// 构建视图创建失败响应
#[cfg(feature = "mat-view")]
pub(super) fn build_view_error_response(error: String, table: &str) -> DsqpResponse {
    let mut result = HashMap::new();
    result.insert("error".into(), json!(error));
    DsqpResponse {
        status: "error".into(),
        data: vec![result],
        total: Some(0),
        operation: "create_view".into(),
        table: table.to_string(),
        error: Some(error),
        error_code: Some(DsqpErrorCode::InternalError),
        ..Default::default()
    }
}

/// 构建视图查询结果响应（根据结果类型分发）
#[cfg(feature = "mat-view")]
pub(super) fn build_view_query_response(
    result: crate::storage::materialized_view::ViewQueryResult,
    table: &str,
) -> DsqpResponse {
    use crate::storage::materialized_view::ViewQueryResult;
    match result {
        ViewQueryResult::Rows(rows) => {
            let total = rows.len() as u64;
            DsqpResponse {
                status: "success".into(),
                data: rows,
                total: Some(total),
                operation: "query_view".into(),
                table: table.to_string(),
                error: None,
                error_code: None,
                ..Default::default()
            }
        }
        ViewQueryResult::Aggregate(agg) => DsqpResponse {
            status: "success".into(),
            data: vec![agg],
            total: Some(1),
            operation: "query_view".into(),
            table: table.to_string(),
            error: None,
            error_code: None,
            ..Default::default()
        },
    }
}

// 测试体全为 mat-view 域函数（parse_view_*/build_view_*）——随 feature 门
//（单测 crate 时 default=[] 不含 mat-view，被测函数 cfg 不可达）
#[cfg(all(test, feature = "mat-view"))]
#[path = "paper_ops_helpers_tests.rs"]
mod tests;
