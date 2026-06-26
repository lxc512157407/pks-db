//! DROP TABLE 操作实现 — 安全检查 + 级联清理。
//!
//! 从 `paper_ops/mod.rs` 拆分（B67/铁律 15），将 drop_table 相关的 4 个方法
//! （前置校验 / 依赖检查 / 级联清理 / 主入口）独立到本文件。

use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse, DsqpSuggestion};
use serde_json::json;
use std::collections::HashMap;

impl crate::executor::DsqpExecutor {
    /// B62: 校验删除前置条件（表名非空、表存在、数据量确认）。
    ///
    /// 返回 `Ok(row_count)` 表示通过；返回 `Err(response)` 表示校验失败，
    /// 调用方应直接返回该错误响应。
    // DsqpResponse 是协议层响应结构体（聚合 data/error/suggestion 等字段），
    // 按业务语义不可拆分；Box 化会污染所有 Err 构造点，收益不抵成本。
    #[allow(clippy::result_large_err)]
    fn validate_drop_preconditions(&self, req: &DsqpRequest) -> Result<u64, DsqpResponse> {
        let table = &req.table;

        if table.is_empty() {
            return Err(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_table".into(),
                table: String::new(),
                error: Some("表名不能为空".into()),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            });
        }

        if self.entity_graph.get(table).is_none() {
            return Err(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!("表 '{}' 不存在，无法删除", table)),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            });
        }

        let row_count = self.storage.count(table).unwrap_or(0);
        let confirm = req.confirm.as_deref().unwrap_or("");

        if row_count > 0 && confirm != "force" {
            return Err(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(row_count),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!(
                    "表 '{}' 包含 {} 条数据，删除将永久丢失。如确认删除，请添加 \"confirm\": \"force\"",
                    table, row_count
                )),
                error_code: Some(DsqpErrorCode::ConfirmRequired),
                retryable: Some(true),
                suggestion: Some(DsqpSuggestion {
                    message: format!(
                        "表 {} 有 {} 条数据，如需强制删除请设置 confirm=force",
                        table, row_count
                    ),
                    corrected_query: None,
                }),
                ..Default::default()
            });
        }

        Ok(row_count)
    }

    /// B62: 收集通过 relation_graph 引用目标表的其他表名列表。
    fn check_drop_dependencies(&self, table: &str) -> Vec<String> {
        let adj = self.relation_graph.adjacency.read();
        adj.iter()
            .filter(|(src, _)| src.as_str() != table)
            .filter(|&(_, edges)| edges.iter().any(|e| e.target_table == table))
            .map(|(src, _)| src.clone())
            .collect()
    }

    /// B62: 级联清理目标表关联的各类索引（向量/文本/去重）。
    fn cascade_cleanup_indexes(&self, table: &str) {
        if let Ok(mut vs) = self.vector_stores.write() {
            vs.remove(table);
        }
        if let Ok(mut ti) = self.text_indexes.write() {
            ti.remove(table);
        }
        if let Ok(mut di) = self.dedup_indexes.write() {
            di.remove(table);
        }
    }

    /// 删除表（DROP TABLE）— 带安全检查
    ///
    /// 三层安全检查：
    /// 1. 表存在性检查：表不存在则返回 TableNotFound
    /// 2. 数据量检查：表有数据时要求 confirm="force"
    /// 3. 依赖检查：其他表通过 relation_graph 引用本表时拒绝删除
    pub fn execute_drop_table(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = &req.table;

        // B62: 校验前置条件（空表名/表存在/数据量确认）
        let row_count = match self.validate_drop_preconditions(req) {
            Ok(n) => n,
            Err(resp) => return Ok(resp),
        };

        // B62: 检查关系依赖
        let dependents = self.check_drop_dependencies(table);

        if !dependents.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(dependents.len() as u64),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!(
                    "表 '{}' 被以下表引用：{}，请先删除这些表的关系定义",
                    table,
                    dependents.join(", ")
                )),
                error_code: Some(DsqpErrorCode::TableNotFound),
                suggestion: Some(DsqpSuggestion {
                    message: format!("需先解除依赖关系：{} → {}", dependents.join(", "), table),
                    corrected_query: None,
                }),
                ..Default::default()
            });
        }

        // B62: 执行删除 + 级联清理索引
        self.storage.drop_table(table)?;
        self.entity_graph.remove(table);
        crate::entity::remove_entity(&self.entity_graph, &self.relation_graph, table);
        self.clear_plan_cache();
        self.cascade_cleanup_indexes(table);

        let mut result = HashMap::new();
        result.insert("table".into(), json!(table));
        result.insert("dropped".into(), json!(true));
        result.insert("rows_deleted".into(), json!(row_count));

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result],
            total: Some(1),
            operation: "drop_table".into(),
            table: table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
