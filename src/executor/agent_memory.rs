//! Agent Memory 模块 - 负责处理 AI Agent 记忆相关操作
//!
//! 职责：
//! 1. Observe：注册观察者
//! 2. Subscribe：Pull 模式事件拉取
//! 3. Remember：短期/长期记忆存储
//! 4. Recall：基于 BM25 的记忆检索

use super::{DsqpExecutor, AUTO_ID, INDEX_REBUILD_LOCK};
use crate::error::{PksError, PksResult};
use crate::protocol::{ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::agent_memory;
use crate::storage::observer::{
    self as obs, cleanup_push_subscription, drain_push_events, has_push_events, pull_events,
    register_push_subscription,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

impl DsqpExecutor {
    /// 注册观察者（Push 模式 - 事件自动写入 push 队列，客户端通过 push action 拉取）
    pub fn execute_observe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = req.table.clone();

        // 检查是否需要过滤条件
        let filters = if !req.filters.is_empty() {
            Some(
                req.filters
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            )
        } else {
            None
        };

        // 使用 push 订阅：回调自动将事件写入 PUSH_QUEUES
        let sub_id = register_push_subscription(&table, filters);

        let mut data = HashMap::new();
        data.insert("subscription_id".into(), json!(sub_id));
        data.insert("table".into(), json!(table));
        data.insert("push_mode".into(), json!("notification"));
        data.insert(
            "transport".into(),
            json!("stdio=MCP notification, http=SSE"),
        );
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![data],
            total: Some(1),
            operation: "observe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// Pull 模式事件拉取 / push 拉取推送事件 / stop 取消订阅
    pub fn execute_subscribe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let data_map = req.data_map();
        let watch_action = data_map.get("watch_action").and_then(|v| v.as_str());

        // M9: 拆分 push/stop 分支为独立方法
        if watch_action == Some("push") {
            return self.handle_watch_push(req, &data_map);
        }
        if watch_action == Some("stop") {
            return self.handle_watch_stop(req, &data_map);
        }

        // 默认：Pull 模式事件拉取
        self.handle_subscribe_pull(req)
    }

    /// M9: 从 push 队列取出待推送事件
    fn handle_watch_push(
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

        let id = sub_id.ok_or_else(|| {
            PksError::ValidationError("watch push 需要 subscription_id".into())
        })?;

        let pending_count = has_push_events(id);
        let events = drain_push_events(id);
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
    fn handle_watch_stop(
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

        let id = sub_id.ok_or_else(|| {
            PksError::ValidationError("watch stop 需要 subscription_id".into())
        })?;

        let cancelled = obs::unregister_observer(id);
        cleanup_push_subscription(id);
        let mut data = HashMap::new();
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
    fn handle_subscribe_pull(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let since = req.since.unwrap_or(0);
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit as usize)
            .unwrap_or(100);
        let events = pull_events(&req.table, since, limit);
        let data: Vec<HashMap<String, serde_json::Value>> = events
            .iter()
            .map(|e| {
                let mut row = HashMap::new();
                row.insert(
                    "event_type".into(),
                    json!(match e.event_type {
                        ChangeEventType::Insert => "insert",
                        ChangeEventType::Update => "update",
                        ChangeEventType::Delete => "delete",
                    }),
                );
                row.insert("table".into(), json!(e.table));
                row.insert("id".into(), json!(e.id));
                row.insert("data".into(), json!(e.data));
                row.insert("timestamp".into(), json!(e.timestamp));
                row
            })
            .collect();
        let total = data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "subscribe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// AI Agent 记忆存储
    pub fn execute_remember(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let content = req
            .data_map()
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if content.is_empty() {
            return Err(PksError::ValidationError(
                "remember content 不能为空".into(),
            ));
        }

        let memory_type = if req.ttl.is_some() {
            agent_memory::MemoryType::ShortTerm
        } else {
            agent_memory::MemoryType::LongTerm
        };

        let importance = req
            .data_map()
            .get("importance")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.5) as f32;

        let mem =
            agent_memory::create_memory(&content, memory_type.clone(), importance, req.data_map());

        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
        let mut values = HashMap::new();
        values.insert("id".into(), json!(mem.id));
        values.insert("content".into(), json!(content));
        values.insert(
            "memory_type".into(),
            json!(match memory_type {
                agent_memory::MemoryType::ShortTerm => "short_term",
                agent_memory::MemoryType::LongTerm => "long_term",
            }),
        );
        values.insert("importance".into(), json!(importance));

        // §10.3.14: scope 作用域标签
        if let Some(ref scope) = req.scope {
            values.insert("scope".into(), json!(scope));
        }

        self.storage.insert(&req.table, key, values.clone())?;

        if let Some(ttl_secs) = req.ttl {
            crate::cache::register_ttl(&req.table, key, ttl_secs);
        }

        if memory_type == agent_memory::MemoryType::LongTerm {
            let _index_write_guard = INDEX_REBUILD_LOCK.write();
            Self::index_text_if_present(&req.table, key, &values);
        }

        Ok(DsqpResponse::ok(
            "remember",
            &req.table,
            vec![values],
            Some(1),
        ))
    }

    /// AI Agent 记忆检索
    pub fn execute_recall(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.query_text.as_deref().unwrap_or("");
        let top_k = req.top_k.unwrap_or(10);

        let search_req = DsqpRequest {
            operation: DsqpOperation::TextSearch,
            table: req.table.clone(),
            query_text: Some(query.to_string()),
            top_k: Some(top_k),
            ..Default::default()
        };

        match self.execute_text_search(&search_req) {
            Ok(mut resp) => {
                resp.operation = "recall".into();
                // §10.3.14: scope 过滤
                if let Some(ref scope) = req.scope {
                    resp.data.retain(|row| {
                        row.get("scope").and_then(|v| v.as_str()) == Some(scope.as_str())
                    });
                    resp.total = Some(resp.data.len() as u64);
                }
                // A84: BM25 相关性优先，importance 作为次级排序（tiebreaker）
                resp.data.sort_by(|a, b| {
                    let bm25_a = a.get("_score").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let bm25_b = b.get("_score").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let imp_a = a.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let imp_b = b.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    // 先比较 BM25 分数（降序），再用 importance 作为次级排序
                    bm25_b
                        .partial_cmp(&bm25_a)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| {
                            imp_b
                                .partial_cmp(&imp_a)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                });
                Ok(resp)
            }
            Err(_) => {
                let fallback = DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: req.table.clone(),
                    pagination: Some(crate::protocol::Pagination {
                        limit: top_k as u64,
                        offset: 0,
                    }),
                    ..Default::default()
                };
                let mut resp = self.execute_select(&fallback)?;
                resp.operation = "recall".into();
                Ok(resp)
            }
        }
    }

    /// AI Agent 记忆删除
    pub fn execute_forget(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let id = req.data_map().get("id").and_then(|v| v.as_i64());

        match id {
            Some(id) => {
                self.storage.delete(&req.table, id)?;
                // 清理索引
                let _index_write_guard = INDEX_REBUILD_LOCK.write();
                Self::remove_vector_index(&req.table, id);
                Self::remove_text_index(&req.table, id);
                let mut data = HashMap::new();
                data.insert("id".into(), json!(id));
                data.insert("forgotten".into(), json!(true));
                Ok(DsqpResponse::ok("forget", &req.table, vec![data], Some(1)))
            }
            None => Err(PksError::ValidationError(
                "forget 操作需要提供 id 字段".into(),
            )),
        }
    }
}
