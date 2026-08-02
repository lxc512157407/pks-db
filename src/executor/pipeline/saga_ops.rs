//! Saga 跨表事务编排模块
//!
//! 职责：
//! 1. 操作字符串解析为 DsqpOperation
//! 2. Saga 跨表事务编排（完整实现，含 SagaStepResult 结构化结果）

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::saga::{SagaExecutor, SagaJournalEntry, SagaStepResult};
use std::collections::HashMap;
impl DsqpExecutor {
    fn ensure_no_incomplete_saga(journal_path: &std::path::Path) -> PksResult<()> {
        let pending = SagaExecutor::recover_incomplete(journal_path).map_err(|e| {
            PksError::TransactionError(format!("L10: saga 日志恢复检查失败: {}", e))
        })?;
        if pending.is_empty() {
            return Ok(());
        }
        tracing::error!(
            "L10: 发现 {} 条未完成 saga 日志，拒绝启动新 saga",
            pending.len()
        );
        Err(PksError::TransactionError(format!(
            "发现 {} 条未完成 saga 日志，请先完成恢复后再执行新 saga",
            pending.len()
        )))
    }

    /// 将操作字符串解析为 DsqpOperation
    ///
    /// B13: 未知操作不再静默变为 Select，而是返回错误以便调用方明确处理。
    /// M11: 补全所有 DsqpOperation 分支（含 v1.3~v4.1 新增操作）。
    /// PR1 修复：改为委托 DsqpOperation::from_str，消除两处重复维护的 match 表。
    /// 新增操作只需在 operation.rs 的 FromStr 中添加一行，此处自动同步。
    pub fn parse_operation(op: &str) -> PksResult<DsqpOperation> {
        use std::str::FromStr;
        DsqpOperation::from_str(op).map_err(PksError::ValidationError)
    }

    /// 返回操作的逆向操作（用于 Abort 回滚）
    /// insert → delete, update → revert(用原 data 恢复), delete → insert(用 data 恢复)
    pub fn reverse_operation(op: &str) -> DsqpOperation {
        match op.to_lowercase().as_str() {
            "insert" => DsqpOperation::Delete,
            "delete" => DsqpOperation::Insert,
            "update" => DsqpOperation::Update, // update 的逆操作仍是 update（用原值覆盖）
            "upsert" => DsqpOperation::Delete,
            _ => DsqpOperation::Delete, // 默认逆操作：删除可能产生的数据
        }
    }

    /// B12: 根据原始操作类型，返回用于恢复快照的逆向操作
    /// update → update（用快照覆盖）；delete → insert（用快照恢复）；upsert → update
    fn reverse_operation_for_snapshot(orig_op: &str) -> DsqpOperation {
        match orig_op.to_lowercase().as_str() {
            "delete" => DsqpOperation::Insert,
            "update" | "upsert" => DsqpOperation::Update,
            _ => DsqpOperation::Update,
        }
    }

    /// B12: 在执行写操作前，捕获受影响行的原始数据
    /// - update/delete: 用 filters 查询受影响行，返回 JSON 数组快照
    /// - 无 filters 或查询失败：返回 None（回退到用户定义的 compensation）
    fn capture_saga_snapshot(
        &self,
        step_req: &DsqpRequest,
        op_lower: &str,
    ) -> Option<serde_json::Value> {
        // 仅 update/delete/upsert 需要快照（insert 是新增，补偿直接 delete）
        if op_lower != "update" && op_lower != "delete" && op_lower != "upsert" {
            return None;
        }
        // 无 filters 无法定位行 → 跳过
        if step_req.filters.is_empty() {
            return None;
        }
        let filters = step_req.filters.clone();

        let select_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: step_req.table.clone(),
            filters,
            ..Default::default()
        };
        let resp = self.execute(&select_req).ok()?;
        if resp.data.is_empty() {
            return None;
        }
        serde_json::to_value(&resp.data).ok()
    }

    /// Saga 跨表事务编排（完整实现，含 SagaStepResult 结构化结果）
    pub fn execute_saga(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.steps.is_empty() {
            return Err(PksError::ValidationError("saga 步骤不能为空".into()));
        }

        // §10.3.4: 批量操作步数上限
        const MAX_BATCH_STEPS: usize = 20;
        if req.steps.len() > MAX_BATCH_STEPS {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "saga".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "批量操作步数 {} 超过上限 {}",
                    req.steps.len(),
                    MAX_BATCH_STEPS
                )),
                error_code: Some(crate::protocol::DsqpErrorCode::BatchLimitExceeded),
                retryable: Some(false),
                ..Default::default()
            });
        }

        // WAL 日志：生成 saga_id，检查未完成 saga
        let journal_path = self
            .saga_journal_dir
            .clone()
            .unwrap_or_else(|| {
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
            })
            .join(format!("saga_journal_{}.jsonl", self.instance_id));
        // EXEC-010 修复：saga_id 用单调递增计数器，避免同毫秒并发生成相同 ID 导致 journal 互相覆盖
        let saga_id = format!("saga_{}", crate::executor::next_txn_id());
        Self::ensure_no_incomplete_saga(&journal_path)?;

        let mut step_results = Vec::new();
        let mut completed_names: Vec<String> = Vec::new();
        // B12: 为每个写操作捕获执行前的原始数据快照，供补偿时恢复使用
        let mut snapshots: HashMap<String, serde_json::Value> = HashMap::new();

        for step in &req.steps {
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation)?,
                table: step.table.clone(),
                data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            // B12: 写操作执行前捕获受影响行的原始数据（用于补偿恢复）
            let op_lower = step.operation.to_lowercase();
            let is_write = matches!(op_lower.as_str(), "update" | "delete" | "upsert");
            if is_write {
                let snapshot = self.capture_saga_snapshot(&step_req, &op_lower);
                if let Some(snap) = snapshot {
                    snapshots.insert(step.name.clone(), snap);
                }
            }

            match self.execute(&step_req) {
                Ok(resp) => {
                    let rows_affected = resp.total.unwrap_or(0);
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: true,
                        rows_affected,
                        error: None,
                    });
                    completed_names.push(step.name.clone());
                    // WAL: 记录步骤成功。持久化失败必须触发补偿并返回错误，禁止静默继续。
                    if let Err(journal_err) = SagaExecutor::write_journal_entry(
                        &journal_path,
                        &SagaJournalEntry {
                            saga_id: saga_id.clone(),
                            step_name: step.name.clone(),
                            step_index: completed_names.len(),
                            success: true,
                            timestamp: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0),
                        },
                    ) {
                        let compensation_results =
                            self.run_saga_compensations(req, &completed_names, &snapshots)?;
                        let complete_result =
                            SagaExecutor::mark_saga_complete(&journal_path, &saga_id);
                        return Err(PksError::StorageError(format!(
                            "saga journal 写入失败: {}; compensation_results={:?}; mark_complete={:?}",
                            journal_err, compensation_results, complete_result
                        )));
                    }
                }
                Err(e) => {
                    let error_msg = e.to_string();
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: false,
                        rows_affected: 0,
                        error: Some(error_msg.clone()),
                    });

                    // 失败：逆序执行补偿
                    let compensation_results =
                        self.run_saga_compensations(req, &completed_names, &snapshots)?;

                    let result = SagaExecutor::failure_with_compensation(
                        step_results,
                        step.name.clone(),
                        error_msg,
                        compensation_results,
                    );
                    SagaExecutor::mark_saga_complete(&journal_path, &saga_id).map_err(|e| {
                        PksError::StorageError(format!("saga 完成标记写入失败: {}", e))
                    })?;
                    return Ok(Self::build_saga_failure_response(result, &req.table));
                }
            }
        }

        // 全部成功
        SagaExecutor::mark_saga_complete(&journal_path, &saga_id)
            .map_err(|e| PksError::StorageError(format!("saga 完成标记写入失败: {}", e)))?;
        let result = SagaExecutor::success(step_results);
        Ok(Self::build_saga_success_response(result, &req.table))
    }

    /// B12: 逆序执行补偿步骤
    ///
    /// 优先使用自动捕获的快照数据，其次用用户定义的 compensation。
    fn run_saga_compensations(
        &self,
        req: &DsqpRequest,
        completed_names: &[String],
        snapshots: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<SagaStepResult>> {
        let mut results = Vec::new();
        for comp_name in completed_names.iter().rev() {
            let snapshot_data = snapshots.get(comp_name);
            let comp_req = match self.build_compensation_request(req, comp_name, snapshot_data)? {
                Some(req) => req,
                None => continue, // 无快照也无补偿，跳过
            };
            match self.execute(&comp_req) {
                Ok(_) => results.push(SagaStepResult {
                    name: format!("compensate_{}", comp_name),
                    success: true,
                    rows_affected: 1,
                    error: None,
                }),
                Err(comp_err) => results.push(SagaStepResult {
                    name: format!("compensate_{}", comp_name),
                    success: false,
                    rows_affected: 0,
                    error: Some(comp_err.to_string()),
                }),
            }
        }
        Ok(results)
    }

    /// B12: 构建单个补偿请求（快照优先，其次用户定义）
    ///
    /// B12fix: 快照是 JSON 数组（Vec<HashMap> 序列化）。update 补偿需要单个
    /// Object 作为 data + 主键 filters 定位行；insert/delete 补偿可接受数组 data。
    fn build_compensation_request(
        &self,
        req: &DsqpRequest,
        comp_name: &str,
        snapshot: Option<&serde_json::Value>,
    ) -> PksResult<Option<DsqpRequest>> {
        let step = req.steps.iter().find(|s| s.name == comp_name);
        if let Some(snap) = snapshot {
            // 有自动快照：用逆向操作恢复
            let reverse_op = Self::reverse_operation_for_snapshot(
                step.map(|s| s.operation.as_str()).unwrap_or("update"),
            );
            let table = step.map(|s| s.table.clone()).unwrap_or_default();

            // update 补偿需要 Object data + id filters；其他操作用原始数组快照
            let (data, filters) = if matches!(reverse_op, DsqpOperation::Update) {
                Self::extract_snapshot_row_for_update(snap)
            } else {
                (snap.clone(), HashMap::new())
            };

            Ok(Some(DsqpRequest {
                operation: reverse_op,
                table,
                data,
                filters,
                ..Default::default()
            }))
        } else if let Some(comp) = req.compensations.get(comp_name) {
            Ok(Some(DsqpRequest {
                operation: Self::parse_operation(&comp.operation)?,
                table: comp.table.clone(),
                data: serde_json::Value::Object(comp.data.clone().into_iter().collect()),
                filters: comp.filters.clone(),
                ..Default::default()
            }))
        } else {
            Ok(None) // 无快照也无补偿，跳过
        }
    }

    /// B12fix: 从快照数组提取第一行作为 update 补偿的 data，
    /// 并从该行提取 id 字段作为 filters（定位行）。
    /// 快照格式为 [{ "id": ..., "field": ... }, ...]（capture_saga_snapshot 产出）。
    fn extract_snapshot_row_for_update(
        snap: &serde_json::Value,
    ) -> (serde_json::Value, HashMap<String, serde_json::Value>) {
        if let Some(arr) = snap.as_array() {
            if let Some(first) = arr.first() {
                // 用 id 字段定位行（PKS-DB 绝大多数表用 id 做主键）
                let filters = first
                    .get("id")
                    .map(|id| HashMap::from([("id".to_string(), id.clone())]))
                    .unwrap_or_default();
                return (first.clone(), filters);
            }
        }
        (snap.clone(), HashMap::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn l10_allows_start_when_no_incomplete_saga() {
        let dir = tempdir().expect("创建临时目录失败");
        let journal_path = dir.path().join("saga_journal.jsonl");
        std::fs::File::create(&journal_path).expect("创建空 saga journal 失败");

        DsqpExecutor::ensure_no_incomplete_saga(&journal_path)
            .expect("没有未完成 saga 日志时应允许启动新 saga");
    }

    #[test]
    fn l10_rejects_start_when_incomplete_saga_exists() {
        let dir = tempdir().expect("创建临时目录失败");
        let journal_path = dir.path().join("saga_journal.jsonl");

        SagaExecutor::write_journal_entry(
            &journal_path,
            &SagaJournalEntry {
                saga_id: "saga_l10_incomplete".to_string(),
                step_name: "step1".to_string(),
                step_index: 1,
                success: true,
                timestamp: 1,
            },
        )
        .expect("写入未完成 saga journal 失败");

        let err = DsqpExecutor::ensure_no_incomplete_saga(&journal_path)
            .expect_err("存在未完成 saga 日志时应拒绝启动新 saga");

        assert!(
            err.to_string().contains("未完成 saga 日志"),
            "unexpected error: {}",
            err
        );
    }
}
