/// 请求后置处理模块 - 缓存刷新、审计日志、事件推送
///
/// 职责：
/// 1. 写操作后清除缓存 + 审计日志
/// 2. 丰富响应元数据（trace_id, has_more, 幂等缓存）
/// 3. 写操作事件推送（Observer 模式）
use super::DsqpExecutor;
use crate::cache;
use crate::protocol::{
    ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse,
};
use crate::storage::approx_query_cache;
use crate::storage::observer::{self as obs, dispatch_event};
use std::sync::Arc;
use std::time::Duration;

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
            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            let fp = cache::fingerprint(
                &req.operation.to_string(), &req.table, &req.filters, &req.fields,
            );
            let arc = cache::put(fp, response.clone(), Some(Duration::from_secs(60)));
            approx_query_cache::cache_put(
                &req.table, &req.filters, &all_fields,
                response.data.clone(), response.total.unwrap_or(0),
            );
            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }
        Ok(response)
    }

    /// 写操作后清除缓存 + 审计日志
    fn handle_write_side_effects(&self, req: &DsqpRequest, response: &DsqpResponse) {
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            cache::invalidate_table(&req.table);
        }

        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
                | DsqpOperation::Upsert | DsqpOperation::Actuate
                | DsqpOperation::Saga | DsqpOperation::Pipeline
                | DsqpOperation::Restore | DsqpOperation::DropView
                | DsqpOperation::VectorCompact
        ) {
            crate::protocol::audit_log::audit(
                "mcp-agent",
                &req.operation.to_string(), &req.table, &req.filters,
                if response.error.is_some() { "error" } else { "success" },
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

        if let Some(id) = response
            .data.first()
            .and_then(|d| d.get("_id").and_then(|v| v.as_i64()))
        {
            let event_type = match req.operation {
                DsqpOperation::Insert => ChangeEventType::Insert,
                DsqpOperation::Update => ChangeEventType::Update,
                DsqpOperation::Delete => ChangeEventType::Delete,
                _ => return,
            };
            let event = ChangeEvent {
                event_type,
                table: req.table.clone(),
                id,
                data: req.data_map(),
                timestamp: obs::current_timestamp(),
            };
            dispatch_event(event);
        }
    }
}

// 引入 PksResult（finalize_response 返回类型）
use crate::error::PksResult;
