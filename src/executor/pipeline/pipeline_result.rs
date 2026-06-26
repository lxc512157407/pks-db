//! Pipeline 结果转换模块
//!
//! 职责：
//! 将 PipelineResult 转换为 HashMap<String, serde_json::Value>，
//! 以便嵌入 DsqpResponse.data 返回给调用方。

// test module 位于文件中部（拆分历史），后面有 impl 代码
#![allow(clippy::items_after_test_module)]

use super::super::DsqpExecutor;
use crate::storage::pipeline::{PipelineResult, PipelineStatus};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

fn serialize_pipeline_step_results<T: Serialize>(results: &T) -> Value {
    match serde_json::to_value(results) {
        Ok(val) => val,
        Err(e) => {
            tracing::error!(
                "L9: pipeline step_results 序列化失败: {}; step_results 不可用",
                e
            );
            json!({"error": format!("step_results unavailable: {}", e)})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::serialize_pipeline_step_results;
    use serde::ser::{Serialize, Serializer};

    struct FailingStepResults;

    impl Serialize for FailingStepResults {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            Err(serde::ser::Error::custom(
                "forced pipeline serialization failure",
            ))
        }
    }

    #[test]
    fn l9_pipeline_step_results_serialization_failure_is_explicit() {
        let value = serialize_pipeline_step_results(&FailingStepResults);
        let message = value
            .get("error")
            .and_then(|v| v.as_str())
            .expect("error object should be returned");
        assert!(message.contains("step_results unavailable"));
        assert!(message.contains("forced pipeline serialization failure"));
    }
}

impl DsqpExecutor {
    /// 将 PipelineResult 转换为 HashMap
    ///
    /// 提取 pipeline_status、total_steps、completed_steps、failed_step、
    /// error、error_handler_triggered、step_results 等字段。
    pub(crate) fn pipeline_result_to_data(
        result: &PipelineResult,
    ) -> HashMap<String, serde_json::Value> {
        let mut data = HashMap::new();
        data.insert(
            "pipeline_status".into(),
            json!(match result.status {
                PipelineStatus::Completed => "completed",
                PipelineStatus::Failed => "failed",
                PipelineStatus::PartiallyCompleted => "partially_completed",
            }),
        );
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("failed_step".into(), json!(result.failed_step));
        data.insert("error".into(), json!(result.error));
        data.insert(
            "error_handler_triggered".into(),
            json!(result.error_handler_triggered),
        );
        data.insert(
            "step_results".into(),
            serialize_pipeline_step_results(&result.step_results),
        );
        data
    }
}
