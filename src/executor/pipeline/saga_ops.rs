//! Saga 跨表事务编排模块
//!
//! 职责：
//! 1. 操作字符串解析为 DsqpOperation
//! 2. Saga 跨表事务编排（完整实现，含 SagaStepResult 结构化结果）

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::saga::{SagaExecutor, SagaStepResult};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 将操作字符串解析为 DsqpOperation
    pub(crate) fn parse_operation(op: &str) -> DsqpOperation {
        match op.to_lowercase().as_str() {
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
            other => {
                // B13: 未知操作不再静默变为 Select，记录警告以便排查拼写错误
                tracing::warn!(
                    operation = other,
                    "未知操作 '{}' 被映射为 Select（可能是拼写错误）",
                    other
                );
                DsqpOperation::Select
            }
        }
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

        for step in &req.steps {
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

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
                    let mut compensation_results = Vec::new();
                    for comp_name in completed_names.iter().rev() {
                        if let Some(comp) = req.compensations.get(comp_name) {
                            let comp_req = DsqpRequest {
                                operation: Self::parse_operation(&comp.operation),
                                table: comp.table.clone(),
                                data: serde_json::Value::Object(
                                    comp.data.clone().into_iter().collect(),
                                ),
                                filters: comp.filters.clone(),
                                ..Default::default()
                            };
                            match self.execute(&comp_req) {
                                Ok(_) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: true,
                                        rows_affected: 1,
                                        error: None,
                                    });
                                }
                                Err(comp_err) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: false,
                                        rows_affected: 0,
                                        error: Some(comp_err.to_string()),
                                    });
                                }
                            }
                        }
                    }

                    let result = SagaExecutor::failure_with_compensation(
                        step_results,
                        step.name.clone(),
                        error_msg,
                        compensation_results,
                    );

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

                    return Ok(DsqpResponse {
                        status: "error".into(),
                        data: vec![data],
                        total: Some(1),
                        operation: "saga".into(),
                        table: req.table.clone(),
                        error: Some(result.error.clone().unwrap_or_default()),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                        ..Default::default()
                    });
                }
            }
        }

        // 全部成功
        let result = SagaExecutor::success(step_results);

        let mut data = HashMap::new();
        data.insert("saga_status".into(), json!("completed"));
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("compensated".into(), json!(false));
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![data],
            total: Some(1),
            operation: "saga".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
