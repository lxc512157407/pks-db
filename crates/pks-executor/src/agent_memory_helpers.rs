//! Agent Memory 辅助模块 — Subscribe/Push/Stop 子路径处理
//!
//! 从 agent_memory.rs 拆分（M9），承担 watch_action 的 push / stop / pull 分支逻辑，
//! 主文件仅保留 dispatch 与公共 API（execute_observe / execute_subscribe）。

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;
use tracing::warn;

#[cfg(feature = "distributed")]
use crate::distributed::cdc::CdcStream;
#[cfg(feature = "distributed")]
use std::sync::Arc;

impl DsqpExecutor {
    /// M9: 从 push 队列取出待推送事件
    pub(crate) fn handle_watch_push(
        &self,
        req: &DsqpRequest,
        data_map: &HashMap<String, serde_json::Value>,
    ) -> PksResult<DsqpResponse> {
        // subscription_id 兼容数字 / 字符串两种形式
        let sub_id = data_map
            .get("subscription_id")
            .or_else(|| req.filters.get("subscription_id"))
            .and_then(|v| v.as_u64())
            .or_else(|| {
                data_map
                    .get("subscription_id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<u64>().ok())
            });

        let id = sub_id
            .ok_or_else(|| PksError::ValidationError("watch push requires subscription_id".into()))?;

        let pending_count = self.observers.has_push_events(id);
        let events = self.observers.drain_push_events(id);
        let data: Vec<HashMap<String, serde_json::Value>> = events
            .iter()
            .map(|e| {
                let mut row = HashMap::new();
                row.insert("event_type".into(), json!(format!("{:?}", e.event_type)));
                row.insert("table".into(), json!(e.table));
                row.insert("id".into(), json!(e.id));
                row.insert("timestamp".into(), json!(e.timestamp));
                row.insert("data".into(), json!(e.data));
                row
            })
            .collect();
        let mut meta = HashMap::new();
        meta.insert("subscription_id".into(), json!(id));
        meta.insert("events_pushed".into(), json!(data.len()));
        meta.insert("pending_before".into(), json!(pending_count));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![meta],
            total: Some(data.len() as u64),
            operation: "watch_push".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// M9: 清理 push 队列 + 取消回调
    pub(crate) fn handle_watch_stop(
        &self,
        req: &DsqpRequest,
        data_map: &HashMap<String, serde_json::Value>,
    ) -> PksResult<DsqpResponse> {
        let sub_id = data_map
            .get("subscription_id")
            .or_else(|| req.filters.get("subscription_id"))
            .and_then(|v| v.as_u64())
            .or_else(|| {
                data_map
                    .get("subscription_id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<u64>().ok())
            });

        let id = sub_id
            .ok_or_else(|| PksError::ValidationError("watch stop requires subscription_id".into()))?;

        let cancelled = self.observers.unregister_observer(id);
        self.observers.cleanup_push_subscription(id);        let mut data = HashMap::new();
        data.insert("subscription_id".into(), json!(id));
        data.insert("cancelled".into(), json!(cancelled));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![data],
            total: Some(1),
            operation: "watch_stop".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// M9: Pull 模式事件拉取
    pub(crate) fn handle_subscribe_pull(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let since = req.since.unwrap_or(0);
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit as usize)
            .unwrap_or(100);

        // DSQP v1.6 §2.8：poll wire 只带 subscription_id 不带 table（spec 形态）。
        // 拉取需按表定位事件缓冲——req.table 为空时按 subscription_id 反查订阅表名。
        let mut effective_table = req.table.clone();
        if effective_table.is_empty()
            && let Some(sub_id) = req
                .data_map()
                .get("subscription_id")
                .and_then(|v| v.as_u64())
                .or_else(|| req.filters.get("subscription_id").and_then(|v| v.as_u64()))
            && let Some(t) = self.observers.subscription_table(sub_id)
        {
            effective_table = t;
        }

        let events: Vec<ChangeEvent> = {
            #[cfg(feature = "distributed")]
            {
                if let Some(stream) = self.cdc_stream_for(req) {
                    match stream.pull(since, limit) {
                        Ok(changeset) => changeset
                            .events
                            .into_iter()
                            .map(|cdc_evt| ChangeEvent {
                                event_type: cdc_evt.change_type,
                                table: cdc_evt.table,
                                id: cdc_evt.id,
                                data: cdc_evt.after,
                                timestamp: cdc_evt.timestamp,
                            })
                            .collect(),
                        Err(err) => {
                            warn!(target: "pks::cdc", error = %err, "cdc pull failed, fallback to local observer");
                            self.observers.pull_events(&effective_table, since, limit)
                        }
                    }
                } else {
                    self.observers.pull_events(&effective_table, since, limit)
                }
            }
            #[cfg(not(feature = "distributed"))]
            {
                self.observers.pull_events(&effective_table, since, limit)
            }
        };

        let data: Vec<HashMap<String, serde_json::Value>> =
            events.iter().map(Self::change_event_to_row).collect();
        let total = data.len() as u64;
        // §2.8：回传最新事件游标（客户端下次 poll 作为 since；无事件时沿用本次 since）
        let latest_id = events.iter().map(|e| e.timestamp).max().unwrap_or(since);
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "subscribe".into(),
            table: effective_table,
            error: None,
            error_code: None,
            latest_id: Some(latest_id),
            ..Default::default()
        })
    }

    pub(crate) fn change_event_to_row(event: &ChangeEvent) -> HashMap<String, serde_json::Value> {
        let mut row = HashMap::new();
        row.insert(
            "event_type".into(),
            json!(match event.event_type {
                ChangeEventType::Insert => "insert",
                ChangeEventType::Update => "update",
                ChangeEventType::Delete => "delete",
            }),
        );
        row.insert("table".into(), json!(event.table.clone()));
        row.insert("id".into(), json!(event.id.clone()));
        row.insert("data".into(), json!(event.data.clone()));
        row.insert("timestamp".into(), json!(event.timestamp));
        row
    }

    #[cfg(feature = "distributed")]
    fn cdc_stream_for(&self, req: &DsqpRequest) -> Option<Arc<dyn CdcStream + Send + Sync>> {
        let manager = self.cdc_manager.as_ref()?;
        let consumer = req
            .filters
            .get("consumer_id")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .unwrap_or("subscribe-pull");

        Some(manager.create_stream(consumer))
    }
}

// plan41.1 P0 批次G：watch push/stop/pull 分支 + ChangeEvent 三态映射
#[cfg(test)]
#[path = "agent_memory_helpers_cov_tests.rs"]
mod agent_memory_helpers_cov_tests;
