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
use serde_json::{json, Value};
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

        // DSQP spec §2.6：memory 是 AI 自有记忆存储，wire 上不带 table。落专用
        // 内部表 __agent_memory（缺则懒建，id/content/memory_type/importance/scope），
        // 显式 table 仍尊重（既有内嵌用法兼容）。
        let table = if req.table.is_empty() {
            const MEMORY_TABLE: &str = "__agent_memory";
            if self.entity_graph.get(MEMORY_TABLE).is_none()
                && !self
                    .storage
                    .list_tables()?
                    .contains(&MEMORY_TABLE.to_string())
            {
                let entity = crate::entity::EntityDef {
                    table_name: MEMORY_TABLE.into(),
                    fields: vec![
                        crate::entity::FieldDef { name: "id".into(), field_type: crate::entity::FieldType::I64, primary_key: true, ..Default::default() },
                        crate::entity::FieldDef { name: "content".into(), field_type: crate::entity::FieldType::String, ..Default::default() },
                        crate::entity::FieldDef { name: "memory_type".into(), field_type: crate::entity::FieldType::String, ..Default::default() },
                        crate::entity::FieldDef { name: "importance".into(), field_type: crate::entity::FieldType::F64, ..Default::default() },
                        // §10.3.14 scope 作用域列——写入侧 :157 早已插入 scope 值，
                        // 但建表 schema 漏列导致 bitcask V3 列绑定静默丢弃，
                        // recall 的 scope 过滤在缺键行上恒空
                        crate::entity::FieldDef { name: "scope".into(), field_type: crate::entity::FieldType::String, ..Default::default() },
                    ],
                    ..Default::default()
                };
                self.storage.create_table(&entity)?;
                self.entity_graph
                    .insert(entity.table_name.clone(), entity);
            }
            MEMORY_TABLE.to_string()
        } else {
            req.table.clone()
        };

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
        let key = self.next_auto_id(&table) as i64;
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

        self.storage.insert(&table, key, values.clone())?;

        if let Some(ttl_secs) = req.ttl {
            self.ttl_manager.register(&table, key, ttl_secs);
        }

        if memory_type == agent_memory::MemoryType::LongTerm {
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
            self.index_text_if_present(&table, key, &values);
        }

        Ok(DsqpResponse::ok(
            "remember",
            &table,
            vec![values],
            Some(1),
        ))
    }

    /// AI Agent 记忆检索
    pub fn execute_recall(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.query_text.as_deref().unwrap_or("");
        let top_k = req.top_k.unwrap_or(10);

        // §2.6：memory 是非 table 操作——MCP 面不带 table，归一到内部
        // 记忆表。此前空表名导致 TextSearch 找不到索引，recall 恒空。
        let recall_table = if req.table.is_empty() {
            "__agent_memory".to_string()
        } else {
            req.table.clone()
        };
        let search_req = DsqpRequest {
            operation: DsqpOperation::TextSearch,
            table: recall_table.clone(),
            query_text: Some(query.to_string()),
            top_k: Some(top_k),
            ..Default::default()
        };

        match self.execute_text_search(&search_req) {
            Ok(mut resp) => {
                resp.operation = "recall".into();
                // 回源补字段：TextSearch 结果行仅含 _id/_score——按 _id 回源
                // 存储行补齐 content/scope/importance（§10.3.14 scope 过滤与
                // AI 可读性都依赖这些字段；此前 scope 过滤在缺键行上恒空）
                for row in resp.data.iter_mut() {
                    if let Some(id) = row.get("_id").and_then(|v| v.as_i64())
                        && let Ok(Some(stored)) = self.storage.get(&recall_table, id)
                    {
                        for (name, val) in stored.iter() {
                            row.entry(name.to_string())
                                .or_insert_with(|| val.to_json_value());
                        }
                    }
                }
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
        // 表解析与 remember 同口径：spec 形态不带 table → 专用内部记忆表。
        let table = if req.table.is_empty() {
            "__agent_memory".to_string()
        } else {
            req.table.clone()
        };

        // spec §2.6 forget 双形态：data.id（内部键）或 filters.content
        // （$contains 文本匹配——按内容遗忘）。filters 命中多行时全删。
        let id = req.data_map().get("id").and_then(|v| v.as_i64());
        if id.is_none() && !req.filters.is_empty() {
            let content_pat = req
                .filters
                .get("content")
                .cloned()
                .map(|v| match v {
                    Value::String(s) => s,
                    Value::Object(map) => map
                        .values()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(""),
                    _ => String::new(),
                })
                .unwrap_or_default();
            let all = self.storage.scan(&table)?;
            let mut forgotten: Vec<HashMap<String, Value>> = Vec::new();
            for row in all.iter() {
                // content 字段位置按 field_names 定位（Row 列式存储）
                let matched = row
                    .field_names
                    .iter()
                    .position(|n| n == "content")
                    .and_then(|idx| row.values.get(idx))
                    .and_then(|cv| cv.as_str())
                    .is_some_and(|s| !content_pat.is_empty() && s.contains(&content_pat));
                if matched {
                    self.storage.delete(&table, row.key)?;
                    // plan53 §2.1 快路径成立前提（2026-10-08）：特权 GC 直删
                    // 也必须 bump generation（Forget 不在写副作用 bump 清单，
                    // 漏 bump 会让 OCC 快路径漏检并发遗忘 + SELECT 缓存过期）。
                    self.bump_generation(&table);
                    // 索引同步清理：recall 走 BM25 文本索引——只删存储行不删
                    // 索引，遗忘后 recall 仍命中（与 id 分支同口径）
                    {
                        let _index_write_guard = self
                            .index_rebuild_lock
                            .write()
                            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
                        self.remove_vector_index(&table, row.key);
                        self.remove_text_index(&table, row.key);
                    }
                    let mut fr = HashMap::new();
                    fr.insert("id".to_string(), json!(row.key));
                    fr.insert("forgotten".to_string(), json!(true));
                    forgotten.push(fr);
                }
            }
            let forgotten_len = forgotten.len();
            return Ok(DsqpResponse::ok(
                "forget",
                &table,
                forgotten,
                Some(forgotten_len as u64),
            ));
        }

        match id {
            Some(id) => {
                self.storage.delete(&table, id)?;
                // plan53 §2.1 快路径成立前提：GC/特权直删必 bump（同上）
                self.bump_generation(&table);
                // 清理索引
                let _index_write_guard = self
                    .index_rebuild_lock
                    .write()
                    .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
                self.remove_vector_index(&table, id);
                self.remove_text_index(&table, id);
                let mut data = HashMap::new();
                data.insert("id".into(), json!(id));
                data.insert("forgotten".into(), json!(true));
                Ok(DsqpResponse::ok("forget", &table, vec![data], Some(1)))
            }
            None => Err(PksError::ValidationError(
                "the forget operation requires the id field or content filters".into(),
            )),
        }
    }
}

// ────────────────── 覆盖测试（校验路径）──────────────────

#[cfg(test)]
mod agent_memory_validation_tests {
    use crate::executor::DsqpExecutor;
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use crate::storage::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// remember 缺 content → ValidationError
    #[test]
    fn remember_requires_content() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::Remember,
            table: String::new(),
            data: json!({}),
            ..Default::default()
        };
        let err = exec.execute_remember(&req).unwrap_err();
        assert!(err.to_string().contains("content"), "{err}");
    }

    /// observe：无过滤条件注册成功并返回 subscription_id
    #[test]
    fn observe_returns_subscription() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::Observe,
            table: "t".into(),
            data: json!({}),
            ..Default::default()
        };
        let resp = exec.execute_observe(&req).unwrap();
        assert_eq!(resp.status, "success");
        assert!(resp.data[0].contains_key("subscription_id"));
    }
}
