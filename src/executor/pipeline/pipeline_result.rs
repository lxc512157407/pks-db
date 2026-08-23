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
                "L9: failed to serialize pipeline step_results: {}; step_results unavailable",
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

    // ==================== 深度bug猎杀：serialize_pipeline_step_results ====================

    /// bug猎杀：serialize_pipeline_step_results 对正常数据
    #[test]
    fn serialize_pipeline_step_results_normal_data() {
        let results = vec![
            serde_json::json!({"name": "step1", "success": true}),
            serde_json::json!({"name": "step2", "success": false}),
        ];
        let value = serialize_pipeline_step_results(&results);
        assert!(value.is_array());
        assert_eq!(value.as_array().unwrap().len(), 2);
    }

    /// bug猎杀：serialize_pipeline_step_results 对空数组
    #[test]
    fn serialize_pipeline_step_results_empty_array() {
        let results: Vec<serde_json::Value> = vec![];
        let value = serialize_pipeline_step_results(&results);
        assert!(value.is_array());
        assert!(value.as_array().unwrap().is_empty());
    }

    /// bug猎杀：serialize_pipeline_step_results 对嵌套结构
    #[test]
    fn serialize_pipeline_step_results_nested() {
        let results = serde_json::json!({
            "steps": [
                {"name": "step1", "output": [1, 2, 3]},
                {"name": "step2", "output": {"key": "value"}}
            ]
        });
        let value = serialize_pipeline_step_results(&results);
        assert!(value.is_object());
        assert!(value.get("steps").is_some());
    }

    /// bug猎杀：serialize_pipeline_step_results 对大数值
    #[test]
    fn serialize_pipeline_step_results_large_numbers() {
        let results = serde_json::json!({
            "count": u64::MAX,
            "offset": i64::MIN,
            "ratio": f64::MAX
        });
        let value = serialize_pipeline_step_results(&results);
        assert!(value.is_object());
    }

    /// bug猎杀：serialize_pipeline_step_results 对特殊字符串
    #[test]
    fn serialize_pipeline_step_results_special_strings() {
        let results = serde_json::json!({
            "name": "test\nwith\nnewlines",
            "path": "C:\\Users\\test",
            "unicode": "中文测试🎉"
        });
        let value = serialize_pipeline_step_results(&results);
        assert!(value.is_object());
    }

    /// bug猎杀：serialize_pipeline_step_results 对布尔值和null
    #[test]
    fn serialize_pipeline_step_results_bool_and_null() {
        let results = serde_json::json!({
            "flag": true,
            "empty": null,
            "zero": 0,
            "false": false
        });
        let value = serialize_pipeline_step_results(&results);
        assert!(value.get("flag").unwrap().as_bool().unwrap());
        assert!(value.get("empty").unwrap().is_null());
        assert_eq!(value.get("zero").unwrap().as_i64().unwrap(), 0);
        assert!(!value.get("false").unwrap().as_bool().unwrap());
    }

    /// bug猎杀：PipelineStatus 枚举的 serde 序列化
    #[test]
    fn pipeline_status_serde_roundtrip() {
        use crate::storage::pipeline::PipelineStatus;
        let statuses = vec![
            PipelineStatus::Completed,
            PipelineStatus::Failed,
            PipelineStatus::PartiallyCompleted,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let deserialized: PipelineStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(deserialized, status);
        }
    }

    /// bug猎杀：PipelineStatus 枚举的 serde 字符串值
    #[test]
    fn pipeline_status_serde_string_values() {
        use crate::storage::pipeline::PipelineStatus;
        assert_eq!(
            serde_json::to_string(&PipelineStatus::Completed).unwrap(),
            "\"completed\""
        );
        assert_eq!(
            serde_json::to_string(&PipelineStatus::Failed).unwrap(),
            "\"failed\""
        );
        assert_eq!(
            serde_json::to_string(&PipelineStatus::PartiallyCompleted).unwrap(),
            "\"partially_completed\""
        );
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
