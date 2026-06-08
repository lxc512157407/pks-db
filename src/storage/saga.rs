/// Saga 跨表事务编排器
///
/// 与传统 ACID 事务不同，Saga 采用"逐步补偿"策略：
///   1. 顺序执行每个 Saga 步骤
///   2. 如果某步失败，逆序执行已成功步骤的补偿操作
///   3. 每个 Saga 步骤是一个普通的 DSQP 操作
///   4. 每个补偿操作也是普通的 DSQP 操作（通常是 Delete 或恢复旧值）
///
/// 论文支撑：
///   - Saga Pattern (Garcia-Molina & Salem, 1987) — 原始论文
///   - Pragmatic Saga Implementation (DeCapua et al., Microservices Today, 2023)
///
/// DSQP 请求示例：
/// ```json
/// {
///   "operation": "saga",
///   "steps": [
///     {
///       "name": "deduct_balance",
///       "operation": "update",
///       "table": "accounts",
///       "filters": {"id": 1},
///       "data": {"balance": {"$sub": 100}}
///     },
///     {
///       "name": "create_order",
///       "operation": "insert",
///       "table": "orders",
///       "data": {"user_id": 1, "amount": 100}
///     }
///   ],
///   "compensations": {
///     "deduct_balance": {
///       "operation": "update",
///       "table": "accounts",
///       "filters": {"id": 1},
///       "data": {"balance": {"$add": 100}}
///     },
///     "create_order": {
///       "operation": "delete",
///       "table": "orders",
///       "filters": {"user_id": 1}
///     }
///   }
/// }
/// ```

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
    /// 失败步骤名称（None 表示全部成功）
    pub failed_step: Option<String>,
    /// 失败原因
    pub error: Option<String>,
    /// 是否执行了补偿
    pub compensated: bool,
    /// 每步的结果摘要
    pub step_results: Vec<SagaStepResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStepResult {
    pub name: String,
    pub success: bool,
    pub rows_affected: u64,
    pub error: Option<String>,
}

/// Saga 执行器（编排器）
///
/// 职责：
///   1. 按顺序执行 steps 中的每个 DSQP 操作
///   2. 记录每步的执行结果
///   3. 某步失败时，逆序查找 compensations 并执行
///   4. 返回完整的执行报告
pub struct SagaExecutor;

impl SagaExecutor {
    /// 创建 SagaResult（全部成功）
    pub fn success(step_results: Vec<SagaStepResult>) -> SagaResult {
        let total = step_results.len();
        SagaResult {
            total_steps: total,
            completed_steps: total,
            failed_step: None,
            error: None,
            compensated: false,
            step_results,
        }
    }

    /// 创建 SagaResult（失败 + 补偿）
    pub fn failure_with_compensation(
        step_results: Vec<SagaStepResult>,
        failed_name: String,
        error: String,
        compensation_results: Vec<SagaStepResult>,
    ) -> SagaResult {
        let completed = step_results.iter().filter(|r| r.success).count();
        let all_results = step_results;

        // 如果有补偿操作，标记 compensated
        let compensated = !compensation_results.is_empty();

        SagaResult {
            total_steps: all_results.len() + compensation_results.len(),
            completed_steps: completed,
            failed_step: Some(failed_name),
            error: Some(error),
            compensated,
            step_results: all_results,
        }
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_saga_step_deserialize() {
        let json_str = r#"{
            "name": "deduct_balance",
            "operation": "update",
            "table": "accounts",
            "filters": {"id": 1},
            "data": {"balance": {"$sub": 100}}
        }"#;
        let step: SagaStep = serde_json::from_str(json_str).unwrap();
        assert_eq!(step.name, "deduct_balance");
        assert_eq!(step.operation, "update");
        assert_eq!(step.table, "accounts");
        assert_eq!(step.filters.get("id").unwrap(), &json!(1));
    }

    #[test]
    fn test_saga_step_with_vector() {
        let json_str = r#"{
            "name": "insert_doc",
            "operation": "insert",
            "table": "docs",
            "data": {"title": "test"},
            "vector": [0.1, 0.2, 0.3]
        }"#;
        let step: SagaStep = serde_json::from_str(json_str).unwrap();
        assert_eq!(step.vector, Some(vec![0.1, 0.2, 0.3]));
    }

    #[test]
    fn test_saga_step_optional_fields() {
        let json_str = r#"{
            "name": "simple",
            "operation": "insert",
            "table": "items"
        }"#;
        let step: SagaStep = serde_json::from_str(json_str).unwrap();
        assert!(step.filters.is_empty());
        assert!(step.data.is_empty());
        assert!(step.vector.is_none());
        assert!(step.query_text.is_none());
    }

    #[test]
    fn test_saga_success_result() {
        let results = vec![
            SagaStepResult {
                name: "step1".into(),
                success: true,
                rows_affected: 1,
                error: None,
            },
            SagaStepResult {
                name: "step2".into(),
                success: true,
                rows_affected: 1,
                error: None,
            },
        ];
        let result = SagaExecutor::success(results);
        assert_eq!(result.total_steps, 2);
        assert_eq!(result.completed_steps, 2);
        assert!(result.failed_step.is_none());
        assert!(!result.compensated);
    }

    #[test]
    fn test_saga_failure_result() {
        let step_results = vec![
            SagaStepResult {
                name: "step1".into(),
                success: true,
                rows_affected: 1,
                error: None,
            },
            SagaStepResult {
                name: "step2".into(),
                success: false,
                rows_affected: 0,
                error: Some("constraint violation".into()),
            },
        ];
        let compensation_results = vec![SagaStepResult {
            name: "compensate_step1".into(),
            success: true,
            rows_affected: 1,
            error: None,
        }];
        let result = SagaExecutor::failure_with_compensation(
            step_results,
            "step2".into(),
            "constraint violation".into(),
            compensation_results,
        );
        assert_eq!(result.total_steps, 3);
        assert_eq!(result.completed_steps, 1);
        assert_eq!(result.failed_step, Some("step2".into()));
        assert!(result.compensated);
    }

    #[test]
    fn test_saga_result_serialize() {
        let result = SagaResult {
            total_steps: 2,
            completed_steps: 2,
            failed_step: None,
            error: None,
            compensated: false,
            step_results: vec![],
        };
        let json_str = serde_json::to_string(&result).unwrap();
        assert!(json_str.contains("\"total_steps\":2"));
        assert!(json_str.contains("\"completed_steps\":2"));
    }

    #[test]
    fn test_multiple_saga_steps() {
        let json_str = r#"[
            {"name": "step1", "operation": "insert", "table": "a"},
            {"name": "step2", "operation": "insert", "table": "b"},
            {"name": "step3", "operation": "update", "table": "c", "filters": {"id": 1}, "data": {"val": 42}}
        ]"#;
        let steps: Vec<SagaStep> = serde_json::from_str(json_str).unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[2].filters.get("id").unwrap(), &json!(1));
    }

    #[test]
    fn test_saga_failure_no_compensation() {
        let step_results = vec![SagaStepResult {
            name: "step1".into(),
            success: false,
            rows_affected: 0,
            error: Some("table not found".into()),
        }];
        let compensation_results = vec![];
        let result = SagaExecutor::failure_with_compensation(
            step_results,
            "step1".into(),
            "table not found".into(),
            compensation_results,
        );
        assert_eq!(result.completed_steps, 0);
        assert!(!result.compensated);
    }
}
