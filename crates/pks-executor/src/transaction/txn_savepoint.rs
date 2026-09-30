//! B-8：子事务保存点（SAVEPOINT / ROLLBACK TO SAVEPOINT / RELEASE SAVEPOINT）
//!
//! # 设计
//!
//! 保存点只快照**内存工作集**（`TxnWorkspace`），不碰存储层事务——存储层事务
//! 由外层 `BEGIN`/`COMMIT`/`ROLLBACK` 掌管（`storage.begin/commit/rollback`）。
//! 因此 ROLLBACK TO SAVEPOINT 撤销的是"自保存点以来尚未提交的写缓冲"，外层
//! 事务仍然活跃、可继续写、最终由 COMMIT 刷盘（或 ROLLBACK 全回滚）。
//!
//! 这与 PostgreSQL 的子事务语义对齐：保存点是一叠可嵌套的检查点，ROLLBACK TO
//! 回到某点但保留该点（可再次回滚到它），RELEASE 销毁该点及其后所有嵌套点。
use super::*;
use crate::write_buffer::TxnWorkspace;

/// 单个保存点：名称 + 工作集快照。
///
/// `TxnWorkspace` 已派生 `Clone`，快照 = `peek_workspace` 克隆当前工作集；
/// 事务尚无任何写缓冲时工作集不存在 → 空工作集（默认）快照。
#[derive(Debug, Clone)]
pub(crate) struct Savepoint {
    pub name: String,
    pub snapshot: TxnWorkspace,
}

/// 从请求解析保存点名：优先 `via["savepoint_name"]`（与 transaction_id 同源风格），
/// 回退 `data["savepoint_name"]`，再回退 `via["name"]`（宽松兼容）。
fn savepoint_name_from(req: &DsqpRequest) -> Option<String> {
    req.via
        .get("savepoint_name")
        .cloned()
        .or_else(|| req.via.get("name").cloned())
        .or_else(|| {
            req.data
                .get("savepoint_name")
                .and_then(|v| v.as_str())
                .map(String::from)
        })
        .filter(|s| !s.is_empty())
}

impl DsqpExecutor {
    /// 判断事务是否活跃：以 `txn_start_times` 注册表为权威（BEGIN 写入、COMMIT/
    /// ROLLBACK 移除；已终结事务登记在 `txn_finalized`，视为不活跃）。
    pub(crate) fn is_txn_active(&self, txn_id: &str) -> bool {
        if let Ok(times) = self.txn_start_times().read() {
            if times.contains_key(txn_id) {
                return true;
            }
        }
        false
    }

    /// SAVEPOINT name —— 对当前活跃事务的工作集拍快照并压栈。
    pub fn execute_savepoint(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| {
                PksError::ValidationError(
                    "transaction_id must not be empty (SAVEPOINT requires an active transaction)"
                        .into(),
                )
            })?;
        if !self.is_txn_active(txn_id) {
            return Err(PksError::TransactionError(format!(
                "no active transaction: {txn_id} (SAVEPOINT requires BEGIN first)"
            )));
        }
        let name = savepoint_name_from(req).ok_or_else(|| {
            PksError::ValidationError("savepoint name must not be empty".into())
        })?;

        // 快照当前工作集（无 pending 写时工作集可能不存在 → 空工作集快照）。
        let snapshot = self.peek_workspace(txn_id).unwrap_or_default();
        let mut sp = self.txn_savepoints.lock();
        let stack = sp.entry(txn_id.to_string()).or_default();
        // PG 语义：同名保存点后，旧的同名点被遗忘（只能回滚到最新同名点）。
        // 移除更早的同名点，新点压栈顶；其后的嵌套保存点顺序保持线性不变。
        if let Some(pos) = stack.iter().position(|s| s.name == name) {
            stack.remove(pos);
        }
        stack.push(Savepoint { name: name.clone(), snapshot });

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("savepoint".into(), json!(name)),
                ("status".into(), json!("established")),
            ])],
            total: Some(1),
            operation: "savepoint".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// ROLLBACK TO [SAVEPOINT] name —— 把内存工作集恢复到该保存点快照。
    ///
    /// 保存点本身保留（可再次回滚到它）；外层事务保持活跃。存储层不受影响。
    pub fn execute_rollback_to_savepoint(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| {
                PksError::ValidationError(
                    "transaction_id must not be empty (ROLLBACK TO SAVEPOINT requires an active transaction)"
                        .into(),
                )
            })?;
        if !self.is_txn_active(txn_id) {
            return Err(PksError::TransactionError(format!(
                "no active transaction: {txn_id}"
            )));
        }
        let name = savepoint_name_from(req)
            .ok_or_else(|| PksError::ValidationError("savepoint name must not be empty".into()))?;

        // 取栈顶向后找第一个同名（即最新同名）= 目标快照。
        let snapshot = {
            let sp = self.txn_savepoints.lock();
            let stack = sp.get(txn_id).ok_or_else(|| {
                PksError::TransactionError(format!("no savepoints in transaction {txn_id}"))
            })?;
            stack
                .iter()
                .rev()
                .find(|s| s.name == name)
                .ok_or_else(|| {
                    PksError::TransactionError(format!(
                        "savepoint '{name}' does not exist in transaction {txn_id}"
                    ))
                })?
                .snapshot
                .clone()
        };

        // 恢复工作集（覆盖当前 pending 写缓冲，等于回滚到保存点）。
        {
            let mut ws = self.txn_workspace.lock();
            ws.insert(txn_id.to_string(), snapshot.clone());
        }
        // 失效涉及表的读缓存：回滚撤掉了保存点后的读/写，回放缓存可能过期。
        let tables: Vec<String> = snapshot.tables.keys().cloned().collect();
        for table in &tables {
            self.cache_manager
                .invalidate_table(&self.cache_table_key(table));
            self.bump_generation(table);
        }

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("savepoint".into(), json!(name)),
                ("status".into(), json!("rolled_back_to_savepoint")),
            ])],
            total: Some(1),
            operation: "rollback_to_savepoint".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// RELEASE [SAVEPOINT] name —— 销毁该保存点及其后（更新）的所有保存点。
    ///
    /// 不回滚任何数据（仅出栈）；外层事务保持活跃，已缓冲写照常保留。
    pub fn execute_release_savepoint(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| {
                PksError::ValidationError(
                    "transaction_id must not be empty (RELEASE SAVEPOINT requires an active transaction)"
                        .into(),
                )
            })?;
        if !self.is_txn_active(txn_id) {
            return Err(PksError::TransactionError(format!(
                "no active transaction: {txn_id}"
            )));
        }
        let name = savepoint_name_from(req)
            .ok_or_else(|| PksError::ValidationError("savepoint name must not be empty".into()))?;

        {
            let mut sp = self.txn_savepoints.lock();
            let stack = sp.get_mut(txn_id).ok_or_else(|| {
                PksError::TransactionError(format!("no savepoints in transaction {txn_id}"))
            })?;
            // 栈顶向后找最新同名位置，换算成正向索引。
            let rev_pos = stack
                .iter()
                .rev()
                .position(|s| s.name == name)
                .ok_or_else(|| {
                    PksError::TransactionError(format!(
                        "savepoint '{name}' does not exist in transaction {txn_id}"
                    ))
                })?;
            let idx = stack.len() - 1 - rev_pos;
            // truncate(idx) 保留 [0..idx)，丢弃 found 及其后所有嵌套保存点。
            stack.truncate(idx);
        }

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("savepoint".into(), json!(name)),
                ("status".into(), json!("released")),
            ])],
            total: Some(1),
            operation: "release_savepoint".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
