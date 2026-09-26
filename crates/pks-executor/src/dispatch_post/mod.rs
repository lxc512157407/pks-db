#[cfg(feature = "learned-index")]
use super::utils::extract_table_filters;
#[cfg(feature = "learned-index")]
use crate::entity::EntityDef;
use crate::protocol::{DsqpOperation, DsqpRequest};
#[cfg(feature = "learned-index")]
use crate::storage::learned_index::QueryType;
#[cfg(feature = "learned-index")]
use dashmap::DashMap;
use serde_json::Value;
use std::collections::HashMap;

/// 记录查询模式到 LAI AdaptiveRouter
#[cfg(feature = "learned-index")]
fn record_lai_query(
    router: &std::sync::RwLock<crate::storage::learned_index::AdaptiveRouter>,
    table: &str,
    filters: &HashMap<String, Value>,
    matched_total: Option<u64>,
    table_total: u64,
    entity_graph: &DashMap<String, EntityDef>,
) {
    let mut router = match router.write() {
        Ok(router) => router,
        Err(poisoned) => {
            tracing::error!("L1: AdaptiveRouter lock poisoned; recovering inner state");
            poisoned.into_inner()
        }
    };
    let table_filters = extract_table_filters(filters, table, entity_graph);
    let query_type = classify_lai_query_type(&table_filters);
    let field = table_filters
        .keys()
        .next()
        .map(|s| s.as_str())
        .unwrap_or("_pk");
    let selectivity = matched_total
        .map(|t| (t as f32 / table_total.max(1) as f32).min(1.0))
        .unwrap_or(0.5);
    router.record_query(table, field, query_type, selectivity);
}

/// 根据过滤条件推断查询类型
#[cfg(feature = "learned-index")]
/// 根据过滤条件推断查询类型
#[cfg(feature = "learned-index")]
fn classify_lai_query_type(filters: &HashMap<String, Value>) -> QueryType {
    if filters.is_empty() {
        return QueryType::FullScan;
    }
    let has_range = filters.values().any(|v| {
        v.as_object().is_some_and(|obj| {
            obj.contains_key("$gt")
                || obj.contains_key("$gte")
                || obj.contains_key("$lt")
                || obj.contains_key("$lte")
                || obj.contains_key("$between")
        })
    });
    if has_range {
        QueryType::RangeScan
    } else {
        QueryType::PointLookup
    }
}

/// 从行数据或请求过滤器中提取 id（用于变更事件推送）。
///
/// **提取顺序**：
/// 1. `row.id` / `row._id`（Insert/Update 标准路径，支持 i64/u64/字符串数字）
/// 2. `row.id.$eq`（过滤器形式 `{"id": {"$eq": 42}}`）
/// 3. **Delete fallback**：`req.filters.id`（Delete response 通常不含行 id，必须从 filters 取）
#[allow(clippy::cognitive_complexity)] // ID 提取逻辑包含多层条件分支处理不同路径（row._id/row.id/过滤器/Delete fallback），拆分会破坏业务完整性
fn extract_change_id(req: &DsqpRequest, row: &HashMap<String, Value>) -> Option<i64> {
    // 尝试 "id" / "_id" 字段
    for key in &["id", "_id"] {
        if let Some(val) = row.get(*key) {
            let n = val
                .as_i64()
                .or_else(|| val.as_u64().map(|n| n as i64))
                .or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok()));
            if let Some(id) = n {
                return Some(id);
            }
        }
    }
    // 过滤器形式：{"id": {"$eq": 42}} 或 {"id": 42}
    if let Some(val) = row.get("id") {
        if let Some(obj) = val.as_object() {
            let n = obj.get("$eq").and_then(|eq| eq.as_i64());
            if let Some(id) = n {
                return Some(id);
            }
        } else if let Some(n) = val.as_i64() {
            return Some(n);
        }
    }
    // Delete fallback：Delete 操作的 response.data 通常为空，从 req.filters 提取 id。
    // 这是修复 W5 zset 删除不更新基数 bug 的关键路径。
    if matches!(req.operation, DsqpOperation::Delete) {
        for key in &["id", "_id"] {
            if let Some(val) = req.filters.get(*key) {
                let n = val.as_i64().or_else(|| val.as_u64().map(|n| n as i64));
                if let Some(id) = n {
                    return Some(id);
                }
            }
        }
    }
    None
}

mod events;
mod finalize;
mod side_effects;

#[cfg(all(test, feature = "learned-index"))]
mod lai_tests;

#[cfg(test)]
mod a_prime_gate_tests;
