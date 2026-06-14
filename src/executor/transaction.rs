//! 事务模块 - 负责处理 Begin, Commit, Rollback 操作
//!
//! 职责：
//! 1. 管理事务生命周期
//! 2. 保证数据一致性（ACID）
//!
//! 事务模式：
//! - 简单事务：begin → 操作 → commit/rollback
//! - 批量事务：通过 DSQP 协议的 transaction 字段

use super::DsqpExecutor;
use super::TXN_ID_COUNTER;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

impl DsqpExecutor {
    /// 开始事务
    ///
    /// # 参数
    /// - `req`: 包含可选的 transaction_id
    ///
    /// # 返回
    /// - 事务 ID 和状态
    pub fn execute_begin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 获取或生成事务 ID
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                let id = TXN_ID_COUNTER.fetch_add(1, Ordering::SeqCst);
                format!("txn_{}", id)
            });

        // 2. 调用存储后端开始事务
        self.storage.begin(&txn_id)?;
        tracing::info!(txn_id = %txn_id, table = %req.table, "事务已开始 (A63)");

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
            ])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 提交事务
    ///
    /// # 参数
    /// - `req`: 包含 transaction_id
    ///
    /// # 返回
    /// - 提交状态
    pub fn execute_commit(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 获取事务 ID
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        // 2. 调用存储后端提交事务
        self.storage.commit(txn_id)?;
        tracing::info!(txn_id = %txn_id, table = %req.table, "事务已提交 (A63)");

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("committed")),
            ])],
            total: Some(1),
            operation: "commit".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 回滚事务
    ///
    /// # 参数
    /// - `req`: 包含 transaction_id
    ///
    /// # 返回
    /// - 回滚状态
    pub fn execute_rollback(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 获取事务 ID
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        // A63: 当前版本不支持自动回滚已写入的数据，仅清理事务状态
        tracing::warn!(
            txn_id = %txn_id,
            table = %req.table,
            "事务回滚：当前版本不支持自动回滚已写入的数据，仅清理事务状态"
        );

        // 2. 调用存储后端回滚事务
        self.storage.rollback(txn_id)?;

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("rolled_back")),
            ])],
            total: Some(1),
            operation: "rollback".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
