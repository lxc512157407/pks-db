//! 更新模块 - 负责处理 Update 操作
//!
//! 职责：
//! 1. 根据过滤条件查找目标记录
//! 2. 执行更新操作（支持原子操作符）
//! 3. 处理 TTL 过期数据

use super::select::{remove_global_secondary_index_key, update_global_secondary_index};
use super::DsqpExecutor;
use crate::cache;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};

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
        let filters = self.extract_table_filters(&req.filters, &req.table);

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

        // 2. 查找匹配的记录
        let rows = if filters.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &filters)?
        };

        // 3. TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();

        // 4. 执行更新
        let mut updated = Vec::new();
        let data_map = req.data_map();
        let txn_id = req.transaction_id();

        for row in rows {
            remove_global_secondary_index_key(row.key);
            // 检查是否包含原子操作符（如 $inc, $set）
            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());

            if has_operators {
                self.storage
                    .update_atomic_with_txn(&req.table, row.key, &data_map, txn_id)?;
            } else {
                self.storage
                    .update_with_txn(&req.table, row.key, data_map.clone(), txn_id)?;
            }

            // 5. 同步索引：清理旧索引，重建新索引（含 auto-embed）
            let _index_write_guard = self.index_rebuild_lock.write().map_err(|e| PksError::Internal(format!("获取索引重建写锁失败: {}", e)))?;
            self.remove_vector_index(&req.table, row.key);
            self.remove_text_index(&req.table, row.key);
            let mut row_data = data_map.clone();
            // 合并已有数据，确保 rebuild 能读到完整字段
            if let Some(existing) = self.storage.get(&req.table, row.key)? {
                for (k, v) in existing.iter() {
                    row_data
                        .entry(k.to_string())
                        .or_insert_with(|| v.to_json_value());
                }
            }
            self.rebuild_indexes(&req.table, row.key, &mut row_data)?;

            // 6. 获取更新后的数据
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
                update_global_secondary_index(&new_row);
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
        Ok(DsqpResponse {
            status: "success".into(),
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
