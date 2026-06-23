/// 请求后置处理模块 - 缓存刷新、审计日志、事件推送
///
/// 职责：
/// 1. 写操作后清除缓存 + 审计日志
/// 2. 丰富响应元数据（trace_id, has_more, 幂等缓存）
/// 3. 写操作事件推送（Observer 模式）
use super::utils::extract_table_filters;
use super::DsqpExecutor;
use crate::cache;
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::approx_query_cache;
use crate::storage::learned_index::{AdaptiveRouter, QueryType};
use crate::storage::observer::{self as obs, dispatch_event};
use crate::storage::ChangeBus;
use crate::storage::ChangeOp;
use dashmap::DashMap;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// LAI 自适应路由器全局实例（进程级单例）
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static ADAPTIVE_ROUTER: once_cell::sync::Lazy<std::sync::RwLock<AdaptiveRouter>> =
    once_cell::sync::Lazy::new(|| std::sync::RwLock::new(AdaptiveRouter::new()));

/// A43: 全局变更广播总线（pub/sub 模式，与 observer callback 并行）
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static CHANGE_BUS: once_cell::sync::Lazy<std::sync::Arc<ChangeBus>> =
    once_cell::sync::Lazy::new(ChangeBus::new);

/// 记录查询模式到 LAI AdaptiveRouter
fn record_lai_query(
    table: &str,
    filters: &HashMap<String, Value>,
    matched_total: Option<u64>,
    table_total: u64,
    entity_graph: &DashMap<String, EntityDef>,
) {
    let Ok(mut router) = ADAPTIVE_ROUTER.write() else {
        return;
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
            let table_total = self
                .storage
                .count(&req.table)
                .unwrap_or_else(|_| response.total.unwrap_or(1));
            record_lai_query(
                &req.table,
                &req.filters,
                response.total,
                table_total,
                &self.entity_graph,
            );
            tracing::debug!(table = %req.table, table_total, "query recorded for LAI");

            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            let cache_table = self.cache_table_key(&req.table);
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &cache_table,
                &req.filters,
                &req.fields,
            );
            let arc = cache::put(
                fp,
                response.clone(),
                Some(Duration::from_secs(60)),
                &cache_table,
            );
            approx_query_cache::cache_put(
                &cache_table,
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
        if matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Upsert
        ) {
            cache::invalidate_table(&self.cache_table_key(&req.table));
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
                | DsqpOperation::DropTable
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

    /// 丰富响应元数据：trace_id, has_more, integrity_hash
    fn enrich_response_metadata(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        let hash = super::dispatch_guard::last_integrity_hash();
        if hash != [0u8; 32] {
            const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
            let mut hex_str = String::with_capacity(64);
            for &byte in &hash {
                hex_str.push(HEX_CHARS[(byte >> 4) as usize] as char);
                hex_str.push(HEX_CHARS[(byte & 0x0f) as usize] as char);
            }
            response.integrity_hash = Some(hex_str);
        }

        if let Some(ref tid) = req.trace_id {
            response.trace_id = Some(tid.clone());
        }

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
            if let Ok(mut cache) = self.idempotency_cache().write() {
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
