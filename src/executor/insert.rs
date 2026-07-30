use super::AUTO_ID;
/// 插入模块 - 负责处理 Insert 和 Upsert 操作
///
/// 职责：
/// 1. 数据验证和转换
/// 2. 自动生成主键（ID）
/// 3. 调用存储后端写入数据
/// 4. 触发自动索引（向量/文本）
///
/// 设计原则：
/// - 单一职责：只负责写入，不关心查询
/// - 自动化：ID 生成和索引自动完成
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::bm25::TextPostingIndex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

impl DsqpExecutor {
    /// 执行插入操作（批量优化）
    pub fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rows = req.data_array();
        if rows.is_empty() {
            return Ok(DsqpResponse::ok("insert", &req.table, vec![], Some(0)));
        }

        // BUG 修复：主键去重。若用户在 data 中提供了主键值，用它作为存储 key，
        // 这样存储层的主键索引会自然去重（相同主键覆盖）。否则用 AUTO_ID 自增。
        // 原先无条件用 AUTO_ID，导致逻辑层 "id" 字段可重复（数据不一致）。
        let pk_field_name = self
            .get_entity(&req.table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()));

        // 批量生成 key 和构建 values
        let mut results = Vec::with_capacity(rows.len());
        let mut batch = Vec::with_capacity(rows.len());
        for row_data in &rows {
            // Bug 修复: 检查主键是否为NULL
            // 如果主键字段存在但值为NULL，应该拒绝而非静默替换为AUTO_ID
            if let Some(pk_name) = &pk_field_name {
                if let Some(pk_value) = row_data.get(pk_name) {
                    if pk_value.is_null() {
                        return Err(PksError::ValidationError(format!(
                            "Primary key '{}' cannot be NULL",
                            pk_name
                        )));
                    }
                }
            }

            // 优先使用用户提供的主键值；未提供时回退 AUTO_ID
            let key = pk_field_name
                .as_ref()
                .and_then(|pk| row_data.get(pk))
                .and_then(|v| v.as_i64())
                .unwrap_or_else(|| AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64);

            // Bug 修复：检查主键是否已存在
            // 如果用户提供的主键值对应的数据已存在，应该返回主键冲突错误
            if pk_field_name.is_some()
                && row_data.contains_key(pk_field_name.as_ref().unwrap())
            {
                if let Some(_existing_row) = self.storage.get(&req.table, key)? {
                    return Err(PksError::ValidationError(format!(
                        "Duplicate primary key '{}': key {} already exists",
                        pk_field_name.as_ref().unwrap(),
                        key
                    )));
                }
            }
            let key = pk_field_name
                .as_ref()
                .and_then(|pk| row_data.get(pk))
                .and_then(|v| v.as_i64())
                .unwrap_or_else(|| AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64);
            let mut values = HashMap::new();
            values.insert("id".into(), json!(key));
            for (field, val) in row_data {
                values.insert(field.clone(), val.clone());
            }
            // Auto-embed：缺失 $vector 时自动生成（统一入口）
            self.auto_embed_if_needed(&req.table, &mut values);
            batch.push((key, values.clone()));
            results.push(values);
        }

        // K9：批量写入（单次 journal append + 批量索引/缓存更新），
        // 替代此前逐条 insert_with_txn + values.clone() 的循环。
        let batch_refs: Vec<(i64, HashMap<String, Value>)> = batch;
        self.storage
            .insert_many_with_txn(&req.table, &batch_refs, req.transaction_id())?;

        // 批量写入后处理索引和 TTL（仅当表有辅助索引时才获取锁）
        let has_vec = self.vector_stores().read().unwrap().contains_key(&req.table);
        let has_text = self.text_indexes().read().unwrap().contains_key(&req.table);
        let has_embed = self
            .get_entity(&req.table)
            .map(|e| !e.embed_fields().is_empty())
            .unwrap_or(false);

        // TTL 注册不需要索引锁
        if let Some(ttl_secs) = req.ttl {
            if ttl_secs > 0 {
                for (key, _) in &batch_refs {
                    self.ttl_manager.register(&req.table, *key, ttl_secs);
                }
            }
        }

        // 仅当表有辅助索引时才获取 index_rebuild_lock
        if has_vec || has_text || has_embed {
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("获取索引重建写锁失败: {}", e)))?;
            for (key, values) in &batch_refs {
                self.index_vector_if_present(&req.table, *key, values)?;
                self.index_text_if_present(&req.table, *key, values);
                if let Some(row) = self.storage.get(&req.table, *key)? {
                    self.gsi_update(&row);
                }
            }
        }

        let total = results.len() as u64;
        Ok(DsqpResponse::ok("insert", &req.table, results, Some(total)))
    }

    /// 执行 Upsert 操作（主键点查短路优化）
    pub fn execute_upsert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let filters = self.extract_table_filters(&req.filters, &req.table);

        // 主键点查短路：避免 scan_filtered 全表扫描
        let existing = if filters.is_empty() {
            vec![]
        } else {
            match self.try_pk_lookup(&req.table, &filters)? {
                Some(arc_row) => {
                    // 点查命中，Arc -> Row（upsert 后续逻辑需要 Vec<Row>）
                    vec![(*arc_row).clone()]
                }
                _ => self.storage.scan_filtered(&req.table, &filters)?,
            }
        };

        let result = if existing.is_empty() {
            let insert_resp = self.execute_insert(req)?;
            let mut data = insert_resp.data;
            for row in &mut data {
                row.insert("upsert_action".into(), json!("inserted"));
            }
            data
        } else {
            // M1: 更新分支提取为独立方法
            self.execute_upsert_update(req, &existing)?
        };

        let total = result.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: result,
            total: Some(total),
            operation: "upsert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// M1: Upsert 更新分支（从 execute_upsert 提取）
    fn execute_upsert_update(
        &self,
        req: &DsqpRequest,
        existing: &[crate::storage::pks_backend::Row],
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        // A72: 更新所有匹配行（原来只更新第一条）
        let data_map = req.data_map();
        let txn_id = req.transaction_id();
        let has_operators = data_map
            .values()
            .any(|v| crate::protocol::parse_update_operation(v).is_some());

        let mut updated = Vec::new();
        for row in existing {
            let key = row.key;

            self.gsi_remove(key);
            if has_operators {
                self.storage
                    .update_atomic_with_txn(&req.table, key, &data_map, txn_id)?;
            } else {
                self.storage
                    .update_with_txn(&req.table, key, data_map.clone(), txn_id)?;
            }

            // 索引同步：清理旧索引，重建新索引（含 auto-embed）
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("获取索引重建写锁失败: {}", e)))?;
            self.remove_vector_index(&req.table, key);
            self.remove_text_index(&req.table, key);
            let mut row_data = data_map.clone();
            if let Some(existing_row) = self.storage.get(&req.table, key)? {
                for (k, v) in existing_row.iter() {
                    row_data
                        .entry(k.to_string())
                        .or_insert_with(|| v.to_json_value());
                }
            }
            self.rebuild_indexes(&req.table, key, &mut row_data)?;

            if let Some(new_row) = self.storage.get(&req.table, key)? {
                self.gsi_update(&new_row);
                let mut row_data: HashMap<String, Value> = (*new_row)
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                row_data.insert("upsert_action".into(), json!("updated"));
                updated.push(row_data);
            }
        }

        tracing::info!(
            matched = existing.len(),
            updated = updated.len(),
            "Upsert 更新了所有匹配行"
        );
        Ok(updated)
    }

    /// 自动索引文本数据（兼容原始字段名：$text, content, text, body, description, title）
    pub(crate) fn index_text_if_present(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, Value>,
    ) {
        let text_val = values
            .get("$text")
            .or_else(|| values.get("content"))
            .or_else(|| values.get("text"))
            .or_else(|| values.get("body"))
            .or_else(|| values.get("description"))
            .or_else(|| values.get("title"));
        if let Some(text_val) = text_val {
            if let Some(text) = text_val.as_str() {
                if !text.is_empty() {
                    if let Ok(mut indexes) = self.text_indexes.write() {
                        let index = indexes
                            .entry(table.to_string())
                            .or_insert_with(TextPostingIndex::new);
                        index.insert_doc(key as u64, text);
                    }
                }
            }
        }
    }
}
