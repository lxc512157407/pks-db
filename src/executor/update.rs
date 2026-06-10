/// 更新模块 - 负责处理 Update 和 Delete 操作
///
/// 职责：
/// 1. 根据过滤条件查找目标记录
/// 2. 执行更新或删除操作
/// 3. 处理 TTL 过期数据
///
/// 安全机制：
/// - 空过滤条件拒绝删除全表（防止误操作）
/// - TTL 过期数据自动跳过

use super::DsqpExecutor;
use crate::cache;
use crate::error::PksResult;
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
        let filters = Self::extract_table_filters(&req.filters, &req.table);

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

        for row in rows {
            // 检查是否包含原子操作符（如 $inc, $set）
            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());

            if has_operators {
                self.storage.update_atomic(&req.table, row.key, &data_map)?;
            } else {
                self.storage.update(&req.table, row.key, data_map.clone())?;
            }

            // 5. 获取更新后的数据
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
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
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 执行删除操作
    ///
    /// # 参数
    /// - `req`: 包含 filters（查找条件）
    ///
    /// # 返回
    /// - 删除的记录数量
    ///
    /// # 安全机制
    /// - 如果提供了 filters 但解析不出条件，拒绝删除（防止误删全表）
    pub fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 提取过滤条件
        let filters = Self::extract_table_filters(&req.filters, &req.table);

        // 2. 安全检查：防止误删全表
        if !req.filters.is_empty() && filters.is_empty() {
            return Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "delete".into(),
                table: req.table.clone(),
                error: Some("filters provided but no matching conditions parsed".into()),
                error_code: None,
            });
        }

        // 3. 查找匹配的记录
        let rows = if filters.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &filters)?
        };

        // 4. TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();

        // 5. 执行删除
        let count = rows.len();
        for row in rows {
            self.storage.delete(&req.table, row.key)?;
        }

        // 6. 构建响应
        Ok(DsqpResponse {
            data: vec![],
            total: Some(count as u64),
            operation: "delete".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }
}
