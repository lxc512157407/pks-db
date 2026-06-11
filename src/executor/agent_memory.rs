/// Agent Memory 模块 - 负责处理 AI Agent 记忆相关操作
///
/// 职责：
/// 1. Observe：注册观察者
/// 2. Subscribe：Pull 模式事件拉取
/// 3. Remember：短期/长期记忆存储
/// 4. Recall：基于 BM25 的记忆检索

use super::{DsqpExecutor, AUTO_ID};
use crate::error::{PksError, PksResult};
use crate::protocol::{ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::agent_memory;
use crate::storage::observer::{self as obs, pull_events, register_observer};
use crate::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

impl DsqpExecutor {
    /// 注册观察者（Push 模式 - 回调记录事件到缓冲区）
    pub fn execute_observe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = req.table.clone();
        let ts = obs::current_timestamp();

        // 检查是否需要过滤条件
        let filters = if !req.filters.is_empty() {
            Some(req.filters.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        } else {
            None
        };

        let sub_id = if let Some(f) = filters {
            obs::register_filtered_observer(&table, f, |_event| {
                // 回调由 dispatch_event 自动触发，事件已存储在 EVENT_BUFFER 中
                // 此处为扩展点，可添加自定义逻辑（如通知外部系统）
            })
        } else {
            register_observer(&table, |_event| {
                // 回调由 dispatch_event 自动触发，事件已存储在 EVENT_BUFFER 中
            })
        };

        let mut data = HashMap::new();
        data.insert("subscription_id".into(), json!(sub_id));
        data.insert("table".into(), json!(table));
        Ok(DsqpResponse {
            data: vec![data],
            total: Some(1),
            operation: "observe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// Pull 模式事件拉取
    pub fn execute_subscribe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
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
            data,
            total: Some(total),
            operation: "subscribe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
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

        let mem = agent_memory::create_memory(
            &content,
            memory_type.clone(),
            importance,
            req.data_map(),
        );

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

        self.storage.insert(&req.table, key, values.clone())?;

        if let Some(ttl_secs) = req.ttl {
            crate::cache::register_ttl(&req.table, key, ttl_secs);
        }

        if memory_type == agent_memory::MemoryType::LongTerm {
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
                resp.data.sort_by(|a, b| {
                    let imp_a = a.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let imp_b = b.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    imp_b.partial_cmp(&imp_a).unwrap_or(std::cmp::Ordering::Equal)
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
        let id = req
            .data_map()
            .get("id")
            .and_then(|v| v.as_i64());

        match id {
            Some(id) => {
                self.storage.delete(&req.table, id)?;
                // 清理索引
                Self::remove_vector_index(&req.table, id);
                Self::remove_text_index(&req.table, id);
                let mut data = HashMap::new();
                data.insert("id".into(), json!(id));
                data.insert("forgotten".into(), json!(true));
                Ok(DsqpResponse::ok(
                    "forget",
                    &req.table,
                    vec![data],
                    Some(1),
                ))
            }
            None => Err(PksError::ValidationError(
                "forget 操作需要提供 id 字段".into(),
            )),
        }
    }
}
