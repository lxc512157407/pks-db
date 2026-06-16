//! Saga 跨表事务编排模块
//!
//! 职责：
//! 1. 操作字符串解析为 DsqpOperation
//! 2. Saga 跨表事务编排（完整实现，含 SagaStepResult 结构化结果）

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::saga::{SagaExecutor, SagaResult, SagaStepResult};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 将操作字符串解析为 DsqpOperation
    ///
    /// B13: 未知操作不再静默变为 Select，而是返回错误以便调用方明确处理。
    pub(crate) fn parse_operation(op: &str) -> PksResult<DsqpOperation> {
        let parsed = match op.to_lowercase().as_str() {
            "select" => DsqpOperation::Select,
            "insert" => DsqpOperation::Insert,
            "update" => DsqpOperation::Update,
            "delete" => DsqpOperation::Delete,
            "aggregate" => DsqpOperation::Aggregate,
            "vectorsearch" | "vector_search" => DsqpOperation::VectorSearch,
            "textsearch" | "text_search" => DsqpOperation::TextSearch,
            "hybridsearch" | "hybrid_search" => DsqpOperation::HybridSearch,
            "observe" => DsqpOperation::Observe,
            "actuate" => DsqpOperation::Actuate,
            "subscribe" => DsqpOperation::Subscribe,
            "remember" => DsqpOperation::Remember,
            "recall" => DsqpOperation::Recall,
            "saga" => DsqpOperation::Saga,
            "pipeline" => DsqpOperation::Pipeline,
            "call" => DsqpOperation::Call,
            "begin" => DsqpOperation::Begin,
            "commit" => DsqpOperation::Commit,
            "rollback" => DsqpOperation::Rollback,
            _ => {
                return Err(PksError::ValidationError(format!(
                    "未知操作 '{}'（可能是拼写错误）",
                    op
                )));
            }
        };
        Ok(parsed)
    }

    /// 返回操作的逆向操作（用于 Abort 回滚）
    /// insert → delete, update → revert(用原 data 恢复), delete → insert(用 data 恢复)
    pub(crate) fn reverse_operation(op: &str) -> DsqpOperation {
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
        Some(serde_json::to_value(&resp.data).ok()?)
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
            let is_write = matches!(
                op_lower.as_str(),
                "update" | "delete" | "upsert"
            );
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

                    return Ok(Self::build_saga_failure_response(result, &req.table));
                }
            }
        }

        // 全部成功
        let result = SagaExecutor::success(step_results);
        Ok(Self::build_saga_success_response(result, &req.table))
    }

    /// 构建 Saga 成功响应
    fn build_saga_success_response(result: SagaResult, table: &str) -> DsqpResponse {
        let mut data = HashMap::new();
        data.insert("saga_status".into(), json!("completed"));
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("compensated".into(), json!(false));
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );
        DsqpResponse {
            status: "success".into(),
            data: vec![data],
            total: Some(1),
            operation: "saga".into(),
            table: table.into(),
            error: None,
            error_code: None,
            ..Default::default()
        }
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
            Ok(Some(DsqpRequest {
                operation: reverse_op,
                table: step.map(|s| s.table.clone()).unwrap_or_default(),
                data: snap.clone(),
                filters: HashMap::new(),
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

    /// 构建 Saga 失败响应（含补偿结果）
    fn build_saga_failure_response(result: SagaResult, table: &str) -> DsqpResponse {
        let mut data = HashMap::new();
        data.insert("saga_status".into(), json!("compensated"));
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("failed_step".into(), json!(result.failed_step));
        data.insert("error".into(), json!(result.error));
        data.insert("compensated".into(), json!(result.compensated));
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );
        DsqpResponse {
            status: "error".into(),
            data: vec![data],
            total: Some(1),
            operation: "saga".into(),
            table: table.into(),
            error: result.error.clone(),
            error_code: Some(DsqpErrorCode::TransactionConflict),
            ..Default::default()
        }
    }
}
