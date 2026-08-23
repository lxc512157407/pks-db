//! Agent Memory 模块 - 负责处理 AI Agent 记忆相关操作
//!
//! 职责：
//! 1. Observe：注册观察者
//! 2. Subscribe：Pull 模式事件拉取（push/stop 分支已拆分到 agent_memory_helpers）
//! 3. Remember：短期/长期记忆存储
//! 4. Recall：基于 BM25 的记忆检索

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::agent_memory;
use serde_json::json;
use std::collections::HashMap;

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
        let sub_id = self.observers.register_push_subscription(&table, filters)?;

        let mut data = HashMap::new();
        data.insert("subscription_id".into(), json!(sub_id));
        data.insert("table".into(), json!(table));
        data.insert("push_mode".into(), json!("notification"));
        data.insert(
            "transport".into(),
            json!("stdio=MCP notification, http=SSE"),
        );
        // DSQP 规范要求：SSE 推送模式返回 push_url
        data.insert("push_url".into(), json!(format!("/dsqp/events/{}", sub_id)));
        data.insert("status".into(), json!("active"));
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

        // M9: push/stop/pull 分支已拆分到 agent_memory_helpers
        if watch_action == Some("push") {
            return self.handle_watch_push(req, &data_map);
        }
        if watch_action == Some("stop") {
            return self.handle_watch_stop(req, &data_map);
        }

        // 默认：Pull 模式事件拉取
        self.handle_subscribe_pull(req)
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
                "remember content must not be empty".into(),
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

        // 创建 MemoryEntry（推进全局 MEMORY_ID 计数器，用于记忆去重/身份）。
        // 🟠-18.8: mem.id 不再用作存储 key（改用 per-table next_auto_id），
        // 保留 create_memory 调用以维持全局计数器语义。
        let _mem =
            agent_memory::create_memory(&content, memory_type.clone(), importance, req.data_map());

        // 🟡-2: per-table auto_id（替代全局 AUTO_ID）
        let key = self.next_auto_id(&req.table) as i64;
        let mut values = HashMap::new();
        // 🟠-18.8 修复：id 字段必须等于存储 key，否则 execute_forget 按 id 调
        // storage.delete(table, id) 永远命中不到（原写 mem.id——全局计数器，与 per-table key 不同）。
        // mem.id 保留在 MemoryEntry 内部用于全局记忆身份，不作为物理定位键。
        values.insert("id".into(), json!(key));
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
            self.ttl_manager.register(&req.table, key, ttl_secs);
        }

        if memory_type == agent_memory::MemoryType::LongTerm {
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
            self.index_text_if_present(&req.table, key, &values);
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
            Err(e) => {
                // B84: recall 降级 fallback 必须记录原因，便于排查 TextSearch 失败
                tracing::warn!(
                    error = %e,
                    table = %req.table,
                    "B84: execute_recall TextSearch failed, falling back to Select mode"
                );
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
                let _index_write_guard = self
                    .index_rebuild_lock
                    .write()
                    .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
                self.remove_vector_index(&req.table, id);
                self.remove_text_index(&req.table, id);
                let mut data = HashMap::new();
                data.insert("id".into(), json!(id));
                data.insert("forgotten".into(), json!(true));
                Ok(DsqpResponse::ok("forget", &req.table, vec![data], Some(1)))
            }
            None => Err(PksError::ValidationError(
                "the forget operation requires the id field".into(),
            )),
        }
    }
}
