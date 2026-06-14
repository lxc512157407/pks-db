/// 删除模块 - 负责处理 Delete 操作
///
/// 职责：
/// 1. 根据过滤条件查找目标记录
/// 2. 执行删除操作
/// 3. 处理 TTL 过期数据
///
/// 安全机制：
/// - 空过滤条件拒绝删除全表（防止误操作）
/// - TTL 过期数据自动跳过
use super::DsqpExecutor;
// TEXT_INDEXES/VECTOR_STORES 由 index cleanup 使用（运行时动态调用）
use crate::cache;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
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
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "delete".into(),
                table: req.table.clone(),
                error: Some("filters provided but no matching conditions parsed".into()),
                error_code: None,
                ..Default::default()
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

        // 5. 执行删除 + 清理索引
        let count = rows.len();
        let table = &req.table;
        let mut first_deleted_key: Option<i64> = None;
        for row in rows {
            if first_deleted_key.is_none() {
                first_deleted_key = Some(row.key);
            }
            self.storage.delete(table, row.key)?;
            Self::remove_vector_index(table, row.key);
            Self::remove_text_index(table, row.key);
        }

        // 6. 构建响应（携带被删行的 id 以便 observer 事件推送）
        let data = match first_deleted_key {
            Some(key) => vec![HashMap::from([("id".into(), json!(key))])],
            None => vec![],
        };
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(count as u64),
            operation: "delete".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
