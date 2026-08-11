//! 更新模块 - 负责处理 Update 操作
//!
//! 职责：
//! 1. 根据过滤条件查找目标记录
//! 2. 执行更新操作（支持原子操作符）
//! 3. 处理 TTL 过期数据

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行更新操作
    ///
    /// # 参数
    /// - `req`: 包含 filters（查找条件）和 data（更新内容）
    ///
    /// # 返回
    /// - 更新成功的记录列表（更新后的数据）
    pub fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 提取过滤条件
        let filters = self.extract_table_filters(&req.filters, &req.table)?;

        // A71: 全表保护 — 空 filters 时拒绝执行（防止误更新全表）
        if filters.is_empty() && req.filters.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "update".into(),
                table: req.table.clone(),
                error: Some(
                    "Update with empty filters is not allowed (full-table protection)".into(),
                ),
                error_code: None,
                ..Default::default()
            });
        }

        // 脏读修复（Phase 3 表级 2PL）：取表写锁，覆盖 read-matching-rows → write
        // 的完整 RMW。与 SELECT 读锁互斥，消除并发 UPDATE 与 SELECT 间的脏读。
        // 显式事务下持久持有到 COMMIT/ROLLBACK；自动提交下语句级释放。
        let _update_write_guard =
            self.acquire_write_lock(&req.table, req.transaction_id())?;

        // 2. 查找匹配的记录
        let rows = if filters.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            // 主键点查短路：避免 scan_filtered 全表扫描（与 select/insert 对齐）
            match self.try_pk_lookup(&req.table, &filters)? {
                Some(arc_row) => vec![(*arc_row).clone()],
                None => self.storage.scan_filtered(&req.table, &filters)?,
            }
        };

        // 3. TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !self.ttl_manager.has_ttl(&req.table, row.key)
                    || !self.ttl_manager.is_expired(&req.table, row.key)
            })
            .collect();

        // 4. 执行更新
        let mut updated = Vec::new();
        let data_map = req.data_map();
        let txn_id = req.transaction_id();

        // Bug修复：获取主键字段名，用于检测 update 是否试图修改主键。
        // update 修改主键会导致索引（bitcask key）与字段（id 值）不一致：
        // 旧 key 仍指向行，但行的 id 字段已变，造成同一行被两个 id 访问。
        let pk_name = self
            .get_entity(&req.table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()));

        // 检查是否包含原子操作符（如 $inc, $set）
        let has_operators = data_map
            .values()
            .any(|v| crate::protocol::parse_update_operation(v).is_some());

        // ── 阶段1：存储层批量更新（无全局索引锁）──
        // 检查表是否有辅助索引（向量/文本/embed），如果没有则完全跳过 index_rebuild_lock
        #[cfg(feature = "vector-search")]
        let has_vec = self.vector_stores().read().unwrap().contains_key(&req.table);
        #[cfg(not(feature = "vector-search"))]
        let has_vec = false;
        #[cfg(feature = "fulltext")]
        let has_text = self.text_indexes().read().unwrap().contains_key(&req.table);
        #[cfg(not(feature = "fulltext"))]
        let has_text = false;
        let has_embed = self
            .get_entity(&req.table)
            .map(|e| !e.embed_fields().is_empty())
            .unwrap_or(false);
        let needs_index_rebuild = has_vec || has_text || has_embed;

        // 主键修改检查
        if let Some(ref pk) = pk_name {
            if let Some(new_val) = data_map.get(pk) {
                if let Some(new_pk) = new_val.as_i64() {
                    for row in &rows {
                        if new_pk != row.key {
                            return Ok(DsqpResponse {
                                status: "error".into(),
                                data: vec![],
                                total: Some(0),
                                operation: "update".into(),
                                table: req.table.clone(),
                                error: Some(format!(
                                    "不允许 update 修改主键 {} ({}→{})，请使用 delete+insert",
                                    pk, row.key, new_pk
                                )),
                                error_code: None,
                                ..Default::default()
                            });
                        }
                    }
                }
            }
        }

        // 提取所有 key
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

        // OCC 工作集：显式事务缓冲到工作集（不写存储），自动提交直接写。
        if let Some(txn_id) = txn_id {
            // 显式事务：缓冲 Update 到工作集
            // 🟡-17.24 修复：显式事务也需区分 put_mode（replace）vs patch 语义
            let put_mode = req.is_put_mode();
            for &key in &keys {
                self.buffer_update(txn_id, &req.table, key, data_map.clone(), put_mode);
            }
        } else {
            // 自动提交：直接写存储（现有行为）
            if req.is_put_mode() {
                let replace_rows: Vec<(i64, std::collections::HashMap<String, serde_json::Value>)> =
                    keys.iter().map(|k| (*k, data_map.clone())).collect();
                self.storage
                    .replace_many_with_txn(&req.table, &replace_rows, None)?;
            } else if has_operators {
                for &key in &keys {
                    self.storage
                        .update_atomic_with_txn(&req.table, key, &data_map, None)?;
                }
            } else {
                self.storage
                    .update_many_with_txn(&req.table, &keys, &data_map, None)?;
            }
        }

        let updated_keys = keys;

        // 索引更新：仅自动提交路径（显式事务延迟到 COMMIT 刷盘后）
        if txn_id.is_none() && needs_index_rebuild {
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("获取索引重建写锁失败: {}", e)))?;

            for key in &updated_keys {
                self.remove_vector_index(&req.table, *key);
                self.remove_text_index(&req.table, *key);
                let mut row_data = data_map.clone();
                if !req.is_put_mode() {
                    // PATCH 模式：合并现有值（保留未更新的字段）
                    if let Some(existing) = self.storage.get(&req.table, *key)? {
                        for (k, v) in existing.iter() {
                            row_data
                                .entry(k.to_string())
                                .or_insert_with(|| v.to_json_value());
                        }
                    }
                }
                self.rebuild_indexes(&req.table, *key, &mut row_data)?;
            }
        }

        // ── 收集更新后的数据（无锁）──
        // 自动提交：从存储读更新后的行。显式事务：从匹配行 + data_map 构造（行在缓冲里，存储读不到）。
        for key in &updated_keys {
            if txn_id.is_some() {
                // 显式事务：行在缓冲里，从匹配的旧行 + data_map 构造响应
                let row_data: HashMap<String, Value> = if let Some(old_row) =
                    rows.iter().find(|r| r.key == *key)
                {
                    let mut data: HashMap<String, Value> = old_row
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect();
                    for (k, v) in &data_map {
                        data.insert(k.clone(), v.clone());
                    }
                    data
                } else {
                    data_map.clone()
                };
                updated.push(row_data);
            } else if let Some(new_row) = self.storage.get(&req.table, *key)? {
                if needs_index_rebuild {
                    self.gsi_update(&new_row);
                }
                updated.push(
                    (*new_row)
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect(),
                );
            }
        }

        // 6. 构建响应
        let total = updated.len() as u64;
        // 🟠-17.13 修复：保存**所有**匹配行的旧值/新值用于审计（等保 Old/New Value）。
        // 原实现只取 rows.first()/updated.first()——多行 UPDATE 只记第一行，
        // 其余行的值变更对审计不可见。现改为收集全部行到 JSON 数组。
        let old_values: Option<Value> = if rows.is_empty() {
            None
        } else {
            let all_old: Vec<Value> = rows
                .iter()
                .map(|row| {
                    let mut map = HashMap::new();
                    for (name, val) in row.field_names.iter().zip(row.values.iter()) {
                        map.insert(name.clone(), val.to_json_value());
                    }
                    serde_json::to_value(map).unwrap_or(Value::Null)
                })
                .collect();
            serde_json::to_value(all_old).ok()
        };
        let new_values: Option<Value> = if updated.is_empty() {
            None
        } else {
            let all_new: Vec<Value> = updated
                .iter()
                .map(|row| serde_json::to_value(row).unwrap_or(Value::Null))
                .collect();
            serde_json::to_value(all_new).ok()
        };

        // Bug修复：当没有记录被更新时返回错误
        if updated.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "update".into(),
                table: req.table.clone(),
                error: Some("No records matched the update criteria".into()),
                error_code: Some(crate::protocol::DsqpErrorCode::NotFound),
                ..Default::default()
            });
        }

        Ok(DsqpResponse {
            status: "success".into(),
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            old_values,
            new_values,
            ..Default::default()
        })
    }
}
