//! Saga 响应构建器
//!
//! 从 saga_ops.rs 拆分，集中管理 Saga 成功/失败响应的序列化逻辑。

#![allow(clippy::items_after_test_module)]

use crate::protocol::{DsqpErrorCode, DsqpResponse};
use crate::storage::saga::SagaResult;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

use super::super::DsqpExecutor;

fn serialize_step_results<T: Serialize>(results: &T, audit_id: &str) -> Value {
    match serde_json::to_value(results) {
        Ok(val) => val,
        Err(e) => {
            tracing::error!(
                "{}: failed to serialize step_results: {}; step_results unavailable",
                audit_id,
                e
            );
            json!({"error": format!("step_results unavailable: {}", e)})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::serialize_step_results;
    use serde::ser::{Serialize, Serializer};

    struct FailingStepResults;

    impl Serialize for FailingStepResults {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            Err(serde::ser::Error::custom("forced serialization failure"))
        }
    }

    #[test]
    fn l8_step_results_serialization_failure_is_explicit() {
        let value = serialize_step_results(&FailingStepResults, "L8");
        let message = value
            .get("error")
            .and_then(|v| v.as_str())
            .expect("error object should be returned");
        assert!(message.contains("step_results unavailable"));
        assert!(message.contains("forced serialization failure"));
    }
}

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
            serialize_step_results(&result.step_results, "L8"),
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
            serialize_step_results(&result.step_results, "L8"),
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
