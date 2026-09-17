//! Saga 线上类型（Plan34 S3-b 预清：自 src/storage/saga/types.rs 下沉）
//!
//! 纯 serde 数据契约；原位 src/storage/saga/types.rs 改 re-export shim，
//! 全库 `crate::storage::saga::SagaStep` 等引用零改动
//! （protocol/request.rs transact 面是主要消费者）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Saga 步骤定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStep {
    /// 步骤名称（用于关联补偿操作）
    pub name: String,
    /// DSQP 操作类型
    pub operation: String,
    /// 目标表
    pub table: String,
    /// 过滤条件（用于 update/delete）
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    /// 操作数据（用于 insert/update）
    #[serde(default)]
    pub data: HashMap<String, Value>,
    /// 向量数据（可选）
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    /// 文本数据（可选）
    #[serde(default)]
    pub query_text: Option<String>,
}

/// Saga 执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaResult {
    /// 总步骤数
    pub total_steps: usize,
    /// 成功步骤数
    pub completed_steps: usize,
    /// 失败步骤名称
    pub failed_step: Option<String>,
    /// 失败原因
    pub error: Option<String>,
    /// 是否执行了补偿
    pub compensated: bool,
    /// 每步的结果摘要
    pub step_results: Vec<SagaStepResult>,
}

/// 单步执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStepResult {
    pub name: String,
    pub success: bool,
    pub rows_affected: u64,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ── SagaStep serde 契约 ─────────────────────────────────────

    #[test]
    fn saga_step_full_deserialization() {
        let json = json!({
            "name": "debit",
            "operation": "update",
            "table": "accounts",
            "filters": {"id": 7},
            "data": {"balance": 100},
            "vector": [0.1, 0.2],
            "query_text": "hello"
        });
        let step: SagaStep = serde_json::from_value(json).unwrap();
        assert_eq!(step.name, "debit");
        assert_eq!(step.operation, "update");
        assert_eq!(step.table, "accounts");
        assert_eq!(step.filters["id"], json!(7));
        assert_eq!(step.data["balance"], json!(100));
        assert_eq!(step.vector, Some(vec![0.1, 0.2]));
        assert_eq!(step.query_text.as_deref(), Some("hello"));
    }

    #[test]
    fn saga_step_optional_fields_default() {
        // serde(default)：filters/data 缺省空 map，vector/query_text 缺省 None
        let json = json!({
            "name": "s1",
            "operation": "insert",
            "table": "t"
        });
        let step: SagaStep = serde_json::from_value(json).unwrap();
        assert!(step.filters.is_empty(), "filters 缺省应为空 map");
        assert!(step.data.is_empty(), "data 缺省应为空 map");
        assert!(step.vector.is_none());
        assert!(step.query_text.is_none());
    }

    #[test]
    fn saga_step_roundtrip() {
        let step = SagaStep {
            name: "step_a".into(),
            operation: "delete".into(),
            table: "logs".into(),
            filters: HashMap::from([("old".to_string(), json!(true))]),
            data: HashMap::new(),
            vector: None,
            query_text: Some("q".into()),
        };
        let bytes = serde_json::to_vec(&step).unwrap();
        let back: SagaStep = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.name, "step_a");
        assert_eq!(back.operation, "delete");
        assert_eq!(back.query_text.as_deref(), Some("q"));
    }

    #[test]
    fn saga_step_missing_required_fields_rejected() {
        // name/operation/table 均为必填
        let json = json!({"name": "s1", "operation": "insert"});
        assert!(serde_json::from_value::<SagaStep>(json).is_err());
    }

    // ── SagaStepResult / SagaResult serde 契约 ──────────────────

    #[test]
    fn saga_step_result_roundtrip() {
        let r = SagaStepResult {
            name: "s".into(),
            success: false,
            rows_affected: 3,
            error: Some("boom".into()),
        };
        let bytes = serde_json::to_vec(&r).unwrap();
        let back: SagaStepResult = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.name, "s");
        assert!(!back.success);
        assert_eq!(back.rows_affected, 3);
        assert_eq!(back.error.as_deref(), Some("boom"));
    }

    #[test]
    fn saga_result_success_shape_roundtrip() {
        let result = SagaResult {
            total_steps: 2,
            completed_steps: 2,
            failed_step: None,
            error: None,
            compensated: false,
            step_results: vec![SagaStepResult {
                name: "a".into(),
                success: true,
                rows_affected: 1,
                error: None,
            }],
        };
        let bytes = serde_json::to_vec(&result).unwrap();
        let back: SagaResult = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.total_steps, 2);
        assert_eq!(back.completed_steps, 2);
        assert!(back.failed_step.is_none());
        assert!(!back.compensated);
        assert_eq!(back.step_results.len(), 1);
    }

    #[test]
    fn saga_result_compensation_shape_roundtrip() {
        let result = SagaResult {
            total_steps: 3,
            completed_steps: 1,
            failed_step: Some("b".into()),
            error: Some("constraint violation".into()),
            compensated: true,
            step_results: vec![],
        };
        let bytes = serde_json::to_vec(&result).unwrap();
        let back: SagaResult = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.failed_step.as_deref(), Some("b"));
        assert!(back.compensated, "补偿标记必须往返保留");
        assert_eq!(back.error.as_deref(), Some("constraint violation"));
    }
}
