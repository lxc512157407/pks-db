//! Pipeline 结果转换模块
//!
//! 职责：
//! 将 PipelineResult 转换为 HashMap<String, serde_json::Value>，
//! 以便嵌入 DsqpResponse.data 返回给调用方。

use super::super::DsqpExecutor;
use crate::storage::pipeline::{PipelineResult, PipelineStatus};
use serde_json::json;
use std::collections::HashMap;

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
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );
        data
    }
}
