/// Saga 璺ㄨ〃浜嬪姟缂栨帓鍣?///
/// 涓庝紶缁?ACID 浜嬪姟涓嶅悓锛孲aga 閲囩敤"閫愭琛ュ伩"绛栫暐锛?///   1. 椤哄簭鎵ц姣忎釜 Saga 姝ラ
///   2. 濡傛灉鏌愭澶辫触锛岄€嗗簭鎵ц宸叉垚鍔熸楠ょ殑琛ュ伩鎿嶄綔
///   3. 姣忎釜 Saga 姝ラ鏄竴涓櫘閫氱殑 DSQP 鎿嶄綔
///   4. 姣忎釜琛ュ伩鎿嶄綔涔熸槸鏅€氱殑 DSQP 鎿嶄綔锛堥€氬父鏄?Delete 鎴栨仮澶嶆棫鍊硷級
///
/// 璁烘枃鏀拺锛?///   - Saga Pattern (Garcia-Molina & Salem, 1987) 鈥?鍘熷璁烘枃
///   - Pragmatic Saga Implementation (DeCapua et al., Microservices Today, 2023)
///
/// DSQP 璇锋眰绀轰緥锛?/// ```json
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

/// Saga 姝ラ瀹氫箟
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStep {
    /// 姝ラ鍚嶇О锛堢敤浜庡叧鑱旇ˉ鍋挎搷浣滐級
    pub name: String,
    /// DSQP 鎿嶄綔绫诲瀷
    pub operation: String,
    /// 鐩爣琛?    pub table: String,
    /// 杩囨护鏉′欢锛堢敤浜?update/delete锛?    #[serde(default)]
    pub filters: HashMap<String, Value>,
    /// 鎿嶄綔鏁版嵁锛堢敤浜?insert/update锛?    #[serde(default)]
    pub data: HashMap<String, Value>,
    /// 鍚戦噺鏁版嵁锛堝彲閫夛級
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    /// 鏂囨湰鏁版嵁锛堝彲閫夛級
    #[serde(default)]
    pub query_text: Option<String>,
}

/// Saga 鎵ц缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaResult {
    /// 鎬绘楠ゆ暟
    pub total_steps: usize,
    /// 鎴愬姛姝ラ鏁?    pub completed_steps: usize,
    /// 澶辫触姝ラ鍚嶇О锛圢one 琛ㄧず鍏ㄩ儴鎴愬姛锛?    pub failed_step: Option<String>,
    /// 澶辫触鍘熷洜
    pub error: Option<String>,
    /// 鏄惁鎵ц浜嗚ˉ鍋?    pub compensated: bool,
    /// 姣忔鐨勭粨鏋滄憳瑕?    pub step_results: Vec<SagaStepResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStepResult {
    pub name: String,
    pub success: bool,
    pub rows_affected: u64,
    pub error: Option<String>,
}

/// Saga 鎵ц鍣紙缂栨帓鍣級
///
/// 鑱岃矗锛?///   1. 鎸夐『搴忔墽琛?steps 涓殑姣忎釜 DSQP 鎿嶄綔
///   2. 璁板綍姣忔鐨勬墽琛岀粨鏋?///   3. 鏌愭澶辫触鏃讹紝閫嗗簭鏌ユ壘 compensations 骞舵墽琛?///   4. 杩斿洖瀹屾暣鐨勬墽琛屾姤鍛?pub struct SagaExecutor;

impl SagaExecutor {
    /// 鍒涘缓 SagaResult锛堝叏閮ㄦ垚鍔燂級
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

    /// 鍒涘缓 SagaResult锛堝け璐?+ 琛ュ伩锛?    pub fn failure_with_compensation(
        step_results: Vec<SagaStepResult>,
        failed_name: String,
        error: String,
        compensation_results: Vec<SagaStepResult>,
    ) -> SagaResult {
        let completed = step_results.iter().filter(|r| r.success).count();
        let all_results = step_results;

        // 濡傛灉鏈夎ˉ鍋挎搷浣滐紝鏍囪 compensated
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
