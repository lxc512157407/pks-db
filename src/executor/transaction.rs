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
use super::{next_txn_id, TXN_TTL_SECS};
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
        // M7 修复：忽略客户端传入的 transaction_id，始终由服务端生成，防止伪造
        let txn_id = {
            let id = self.next_txn_id();
            format!("txn_{}", id)
        };

        // 2. 调用存储后端开始事务
        self.storage.begin(&txn_id)?;

        // L8 修复：记录事务开始时间，用于 commit/rollback 时 TTL 检查
        // B76: 锁失败必须传播错误，否则 TTL 僵尸检测失效
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("获取事务时间表锁失败（begin）: {}", e))
            })?
            .insert(txn_id.clone(), std::time::Instant::now());

        tracing::info!(txn_id = %txn_id, table = %req.table, "事务已开始 (A63, L8 TTL={}s)", TXN_TTL_SECS);

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
                ("ttl_seconds".into(), json!(TXN_TTL_SECS)),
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
        // Bug修复：使用 req.transaction_id() 统一入口（支持 via 和 data 两种来源）。
        // 修复前只查 data，忽略 via，导致通过 via 传 transaction_id 的调用方被误拒。
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        // L8 修复：TTL 检查 — 僵尸事务拒绝 commit，避免长时间持有快照
        self.check_txn_ttl(txn_id)?;

        // 2. 调用存储后端提交事务
        self.storage.commit(txn_id)?;

        // Phase 3 表级 2PL：释放该事务持有的所有表写锁（commit 后写入对外可见，
        // 之前持锁期间阻塞的 SELECT 此时可读到 committed 数据）。
        self.release_all_write_locks(txn_id);

        // L8: 提交后清理开始时间
        // B76: 锁失败必须传播错误，避免僵尸时间残留污染后续 TTL 检查
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("获取事务时间表锁失败（commit）: {}", e))
            })?
            .remove(txn_id);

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
        // Bug修复：使用 req.transaction_id() 统一入口（支持 via 和 data 两种来源）。
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| PksError::ValidationError("transaction_id 不能为空".into()))?;

        // L8 修复：TTL 检查 — 僵尸事务拒绝 rollback（回滚旧快照可能覆盖新写入）
        self.check_txn_ttl(txn_id)?;

        tracing::info!(
            txn_id = %txn_id,
            table = %req.table,
            "事务回滚：由存储后端按事务快照恢复数据"
        );

        // 2. 调用存储后端回滚事务
        self.storage.rollback(txn_id)?;

        // Phase 3 表级 2PL：释放该事务持有的所有表写锁（rollback 后写入被 undo
        // 恢复，持锁期间阻塞的 SELECT 此时可读到回滚后的旧状态）。
        self.release_all_write_locks(txn_id);

        // L8: 回滚后清理开始时间
        // B76: 锁失败必须传播错误
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("获取事务时间表锁失败（rollback）: {}", e))
            })?
            .remove(txn_id);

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

    /// L8 修复：检查事务是否超时（僵尸事务）
    ///
    /// 超过 TXN_TTL_SECS 秒的事务视为僵尸，拒绝 commit/rollback，
    /// 避免长时间持有快照/锁导致资源泄漏或数据不一致。
    /// 注：未在 TXN_START_TIMES 中的事务（如服务重启后残留）跳过检查，
    /// 交由存储后端自行处理（后端若已 GC 该事务会自然报错）。
    fn check_txn_ttl(&self, txn_id: &str) -> PksResult<()> {
        let elapsed = match self.txn_start_times().read() {
            Ok(times) => times.get(txn_id).map(|t| t.elapsed()),
            Err(poisoned) => {
                tracing::error!(txn_id = %txn_id, "事务时间表读锁中毒，恢复后继续 TTL 检查");
                poisoned.into_inner().get(txn_id).map(|t| t.elapsed())
            }
        };
        if let Some(elapsed) = elapsed {
            if elapsed.as_secs() > TXN_TTL_SECS {
                return Err(PksError::InvalidOperation(format!(
                    "事务 {} 已超时（{}s > TTL {}s），拒绝提交/回滚；请重新开启事务",
                    txn_id,
                    elapsed.as_secs(),
                    TXN_TTL_SECS
                )));
            }
        }
        Ok(())
    }
}
