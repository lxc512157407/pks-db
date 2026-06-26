//! Saga 响应构建器
//!
//! 从 saga_ops.rs 拆分，集中管理 Saga 成功/失败响应的序列化逻辑。

use crate::protocol::{DsqpErrorCode, DsqpResponse};
use crate::storage::saga::SagaResult;
use serde_json::json;
use std::collections::HashMap;

use super::super::DsqpExecutor;

impl DsqpExecutor {
    /// 构建 Saga 成功响应
    pub(super) fn build_saga_success_response(result: SagaResult, table: &str) -> DsqpResponse {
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

    /// 构建 Saga 失败响应（含补偿结果）
    pub(super) fn build_saga_failure_response(result: SagaResult, table: &str) -> DsqpResponse {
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
