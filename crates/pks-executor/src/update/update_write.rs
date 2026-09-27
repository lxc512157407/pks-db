//! UPDATE 持化与索引（自 update.rs 1:1 下沉）：persist/write_to_storage/rebuild/merge/collect。

//! 更新模块 - 负责处理 Update 操作
//!
//! 职责：
//! 1. 根据过滤条件查找目标记录
//! 2. 执行更新操作（支持原子操作符）
//! 3. 处理 TTL 过期数据

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::Row;
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {

    /// 写入存储：显式事务缓冲到工作集（COMMIT 时刷盘），自动提交委托 [`write_update_to_storage`]。
    pub(crate) fn persist_update_batch(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        data_map: &HashMap<String, Value>,
        txn_id: Option<&str>,
        has_operators: bool,
    ) -> PksResult<()> {
        if let Some(txn_id) = txn_id {
            // 显式事务：缓冲 Update 到工作集
            // 🟡-17.24 修复：显式事务也需区分 put_mode（replace）vs patch 语义
            let put_mode = req.is_put_mode();
            for &key in keys {
                self.buffer_update(txn_id, &req.table, key, data_map.clone(), put_mode);
            }
            return Ok(());
        }
        // 自动提交：直接写存储（现有行为）
        self.write_update_to_storage(req, keys, data_map, has_operators)
    }

    /// 自动提交路径写存储：PUT（replace）vs 原子操作符 vs 普通批量 update。
    pub(crate) fn write_update_to_storage(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        data_map: &HashMap<String, Value>,
        has_operators: bool,
    ) -> PksResult<()> {
        if req.is_put_mode() {
            let replace_rows: Vec<(i64, HashMap<String, Value>)> =
                keys.iter().map(|k| (*k, data_map.clone())).collect();
            self.storage
                .replace_many_with_txn(&req.table, &replace_rows, None)?;
        } else if has_operators {
            for &key in keys {
                self.storage
                    .update_atomic_with_txn(&req.table, key, data_map, None)?;
            }
        } else {
            self.storage
                .update_many_with_txn(&req.table, keys, data_map, None)?;
        }
        Ok(())
    }

    /// 索引重建：仅自动提交路径（显式事务延迟到 COMMIT 刷盘后）。
    pub(crate) fn rebuild_update_indexes(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        data_map: &HashMap<String, Value>,
        txn_id: Option<&str>,
        needs_index_rebuild: bool,
    ) -> PksResult<()> {
        if txn_id.is_some() || !needs_index_rebuild {
            return Ok(());
        }
        let _index_write_guard = self
            .index_rebuild_lock
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
        for key in keys {
            self.remove_vector_index(&req.table, *key);
            self.remove_text_index(&req.table, *key);
            let mut row_data = self.merge_patch_row(req, *key, data_map)?;
            self.rebuild_indexes(&req.table, *key, &mut row_data)?;
        }
        Ok(())
    }

    /// 构造重建索引用的行数据：PATCH 模式合并现有值（保留未更新的字段），PUT 模式用 data_map。
    pub(crate) fn merge_patch_row(
        &self,
        req: &DsqpRequest,
        key: i64,
        data_map: &HashMap<String, Value>,
    ) -> PksResult<HashMap<String, Value>> {
        let mut row_data = data_map.clone();
        if !req.is_put_mode() {
            // PATCH 模式：合并现有值（保留未更新的字段）
            if let Some(existing) = self.storage.get(&req.table, key)? {
                for (k, v) in existing.iter() {
                    row_data
                        .entry(k.to_string())
                        .or_insert_with(|| v.to_json_value());
                }
            }
        }
        Ok(row_data)
    }

    /// 收集更新后的数据：显式事务从旧行+data_map 构造，自动提交从存储读。
    pub(crate) fn collect_updated_rows(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        rows: &[Row],
        data_map: &HashMap<String, Value>,
        txn_id: Option<&str>,
        needs_index_rebuild: bool,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        if txn_id.is_some() {
            // 显式事务：行在缓冲里，从匹配的旧行 + data_map 构造响应
            Ok(Self::collect_explicit_txn_updated(keys, rows, data_map))
        } else {
            self.collect_autocommit_updated(req, keys, needs_index_rebuild)
        }
    }

    /// 显式事务：从匹配的旧行叠加 data_map 构造更新后行。
    pub(crate) fn collect_explicit_txn_updated(
        keys: &[i64],
        rows: &[Row],
        data_map: &HashMap<String, Value>,
    ) -> Vec<HashMap<String, Value>> {
        let mut updated = Vec::new();
        for key in keys {
            let row_data: HashMap<String, Value> =
                if let Some(old_row) = rows.iter().find(|r| r.key == *key) {
                    let mut data: HashMap<String, Value> = old_row
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect();
                    for (k, v) in data_map {
                        data.insert(k.clone(), v.clone());
                    }
                    data
                } else {
                    data_map.clone()
                };
            updated.push(row_data);
        }
        updated
    }

    /// 自动提交：从存储读更新后的行（必要时同步 GSI）。
    pub(crate) fn collect_autocommit_updated(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        needs_index_rebuild: bool,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        let mut updated = Vec::new();
        for key in keys {
            if let Some(new_row) = self.storage.get(&req.table, *key)? {
                if needs_index_rebuild {
                    // G1 修复：先清该 key 的旧 GSI 条目再重建。原实现只
                    // gsi_update 无 gsi_remove——Update 未变字段（如 status
                    // 保持原值）时 EqualityIndex 重复压入同 (field,value,ptr)，
                    // probe_gsi 返回两份 → SELECT 重复行。对齐 upsert 更新
                    // 分支（insert.rs）remove→update 的既有正确先例。
                    self.gsi_remove(*key);
                    self.gsi_update(&req.table, &new_row);
                    // G4 配套：标记已初始化（同 insert 收尾）
                    self.gsi_mark_initialized(&req.table);
                }
                updated.push(
                    (*new_row)
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect(),
                );
            }
        }
        Ok(updated)
    }

    /// 构建审计旧值 JSON 数组（空集返回 None）。
    pub(crate) fn build_old_values(rows: &[Row]) -> Option<Value> {
        if rows.is_empty() {
            return None;
        }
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
    }

    /// 构建审计新值 JSON 数组（空集返回 None）。
    pub(crate) fn build_new_values(updated: &[HashMap<String, Value>]) -> Option<Value> {
        if updated.is_empty() {
            return None;
        }
        let all_new: Vec<Value> = updated
            .iter()
            .map(|row| serde_json::to_value(row).unwrap_or(Value::Null))
            .collect();
        serde_json::to_value(all_new).ok()
    }
}
