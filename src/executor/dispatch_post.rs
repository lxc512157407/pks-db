/// 请求后置处理模块 - 缓存刷新、审计日志、事件推送
///
/// 职责：
/// 1. 写操作后清除缓存 + 审计日志
/// 2. 丰富响应元数据（trace_id, has_more, 幂等缓存）
/// 3. 写操作事件推送（Observer 模式）
use super::DsqpExecutor;
use crate::cache;
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::approx_query_cache;
use crate::storage::learned_index::{AdaptiveRouter, QueryType};
use crate::storage::observer::{self as obs, dispatch_event};
use crate::storage::ChangeBus;
use crate::storage::ChangeOp;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// LAI 自适应路由器全局实例（进程级单例）
static ADAPTIVE_ROUTER: once_cell::sync::Lazy<std::sync::RwLock<AdaptiveRouter>> =
    once_cell::sync::Lazy::new(|| std::sync::RwLock::new(AdaptiveRouter::new()));

/// A43: 全局变更广播总线（pub/sub 模式，与 observer callback 并行）
static CHANGE_BUS: once_cell::sync::Lazy<std::sync::Arc<ChangeBus>> =
    once_cell::sync::Lazy::new(ChangeBus::new);

/// A68: 全表行数缓存 — 无过滤条件查询时由 response.total 回填，供 selectivity 计算使用
static TABLE_ROW_CACHE: once_cell::sync::Lazy<std::sync::RwLock<HashMap<String, u64>>> =
    once_cell::sync::Lazy::new(|| std::sync::RwLock::new(HashMap::new()));

/// A68: 获取表行数估计（从缓存读取，未命中时返回 None）
fn get_table_row_estimate(table: &str) -> Option<u64> {
    TABLE_ROW_CACHE.read().ok()?.get(table).copied()
}

/// A68: 更新表行数缓存（无过滤条件的全表扫描时调用）
fn update_table_row_estimate(table: &str, total: u64) {
    if let Ok(mut cache) = TABLE_ROW_CACHE.write() {
        cache.insert(table.to_string(), total);
    }
}

/// 记录查询模式到 LAI AdaptiveRouter
fn record_lai_query(table: &str, filters: &HashMap<String, Value>, total: Option<u64>) {
    let Ok(mut router) = ADAPTIVE_ROUTER.write() else {
        return;
    };
    let table_filters = DsqpExecutor::extract_table_filters(filters, table);
    let query_type = classify_lai_query_type(&table_filters);
    let field = table_filters
        .keys()
        .next()
        .map(|s| s.as_str())
        .unwrap_or("_pk");
    let selectivity = total
        .map(|t| {
            // A68: 用返回行数 / 全表行数计算 selectivity，全表行数从缓存读取
            let table_total = get_table_row_estimate(table).unwrap_or(t.max(1));
            (t as f32 / table_total as f32).min(1.0)
        })
        .unwrap_or(0.5);
    router.record_query(table, field, query_type, selectivity);
}

/// 根据过滤条件推断查询类型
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

impl DsqpExecutor {
    /// 后置处理：缓存刷新、审计日志、事件推送、结果缓存
    pub(crate) fn finalize_response(
        &self,
        req: &DsqpRequest,
        mut response: DsqpResponse,
    ) -> PksResult<DsqpResponse> {
        self.handle_write_side_effects(req, &response);
        self.enrich_response_metadata(req, &mut response);
        self.dispatch_change_events(req, &response);
        self.handle_cache_and_idempotent(req, &mut response);

        if req.operation == DsqpOperation::Select {
            // LAI: 记录查询模式到自适应路由器
            record_lai_query(&req.table, &req.filters, response.total);
            tracing::debug!(table = %req.table, "query recorded for LAI");

            // A68: 无过滤条件时（全表扫描），response.total 即全表行数，更新行数缓存
            let table_filters = Self::extract_table_filters(&req.filters, &req.table);
            if table_filters.is_empty() {
                if let Some(total) = response.total {
                    update_table_row_estimate(&req.table, total);
                }
            }

            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            let arc = cache::put(fp, response.clone(), Some(Duration::from_secs(60)));
            approx_query_cache::cache_put(
                &req.table,
                &req.filters,
                &all_fields,
                response.data.clone(),
                response.total.unwrap_or(0),
            );
            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }
        Ok(response)
    }

    /// 写操作后清除缓存 + 审计日志
    fn handle_write_side_effects(&self, req: &DsqpRequest, response: &DsqpResponse) {
        // A67: Upsert 也需清除查询缓存
        if matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Upsert
        ) {
            cache::invalidate_table(&req.table);
        }

        if matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Upsert
                | DsqpOperation::Actuate
                | DsqpOperation::Saga
                | DsqpOperation::Pipeline
                | DsqpOperation::Restore
                | DsqpOperation::DropView
                | DsqpOperation::VectorCompact
        ) {
            crate::protocol::audit_log::audit(
                "mcp-agent",
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                if response.error.is_some() {
                    "error"
                } else {
                    "success"
                },
                response.data.len() as u64,
                req.trace_id.as_deref(),
                None,
            );
        }
    }

    /// 丰富响应元数据：trace_id, has_more
    fn enrich_response_metadata(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        if let Some(ref tid) = req.trace_id {
            response.trace_id = Some(tid.clone());
        }

        // has_more 计算
        if let (Some(total), Some(page), Some(page_size)) =
            (response.total, response.page, response.page_size)
        {
            if page_size > 0 {
                response.has_more = Some((page * page_size) < total);
            }
        }
    }

    /// 幂等结果缓存
    fn handle_cache_and_idempotent(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        if let Some(ref key) = req.idempotency_key {
            if let Ok(mut cache) = super::IDEMPOTENCY_CACHE.write() {
                // A66: 清理过期幂等缓存（超过 24 小时），防止无限增长
                cache.retain(|_, (_, ts)| ts.elapsed().as_secs() < 86400);
                cache.insert(key.clone(), (response.clone(), std::time::Instant::now()));
            }
        }
    }

    /// 写操作事件推送（Observer 模式）
    fn dispatch_change_events(&self, req: &DsqpRequest, response: &DsqpResponse) {
        if !matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            return;
        }

        let event_type = match req.operation {
            DsqpOperation::Insert => ChangeEventType::Insert,
            DsqpOperation::Update => ChangeEventType::Update,
            DsqpOperation::Delete => ChangeEventType::Delete,
            _ => return,
        };

        // A61: 遍历所有变更行，而非仅取 first()
        for row in &response.data {
            if let Some(id) = row
                .get("id")
                .or_else(|| row.get("_id"))
                .and_then(|v| v.as_i64())
            {
                let event = ChangeEvent {
                    event_type: event_type.clone(),
                    table: req.table.clone(),
                    id,
                    data: req.data_map(),
                    timestamp: obs::current_timestamp(),
                };
                dispatch_event(event);

                // A43: 同时广播到 ChangeBus 供 pub/sub 订阅者使用
                let change_op = match event_type {
                    ChangeEventType::Insert => ChangeOp::Insert,
                    ChangeEventType::Update => ChangeOp::Update,
                    ChangeEventType::Delete => ChangeOp::Delete,
                };
                let key = id.to_string();
                CHANGE_BUS.notify(&req.table, key.as_bytes(), change_op);
            }
        }
    }
}

// 引入 PksResult（finalize_response 返回类型）
use crate::error::PksResult;
