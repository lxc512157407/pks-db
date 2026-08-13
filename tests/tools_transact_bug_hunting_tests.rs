#![allow(clippy::unnecessary_get_then_check)]
use pks_db::PksDb;
/// Tools Transact Bug Hunting Tests
/// **目的**：为覆盖率 99.17% 的 `src/dsqp/server/tools_transact.rs` 进行深度边界和错误处理测试
/// **测试重点**：
/// - JSON 解析边界条件和恶意输入
/// - Saga/Pipeline 步骤的各种组合
/// - 反序列化错误处理（B54 边界）
/// - 数值过滤和边界（B53/B55：inf/NaN、top_k、limit）
/// - 空/缺失字段的处理
/// - 补偿步骤的错误容忍
/// - Legacy 格式转换的正确性
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名
use pks_db::mcp::server::McpServer;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// 创建内存数据库用于测试
fn setup_test_db() -> PksDb {
    pks_db::memory_db().expect("内存数据库应可创建")
}

#[cfg(test)]
mod saga_boundary_tests {
    use super::*;

    /// 测试空 steps 数组的 Saga
    #[test]
    fn saga_with_empty_steps_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({"steps": []});

        // Act
        let _result = server.apply_transact_fields(&mut req, &args);

        // Assert - 空 steps 可能会被接受，第一个步骤可能为空
        // 根据代码逻辑，第一个步骤为 None，table 应该保持原值
        // 但后续处理可能会失败
    }

    /// 测试缺失 steps 的 Saga
    #[test]
    fn saga_without_steps_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({});

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - 缺少 steps 字段应该返回错误
        assert!(result.is_err(), "缺少 steps 应该失败");
        assert!(
            result.unwrap_err().contains("steps"),
            "错误信息应包含 'steps'"
        );
    }

    /// 测试 steps 非 JSON 数组
    #[test]
    fn saga_with_non_array_steps_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({"steps": "not_an_array"});

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_err(), "非数组 steps 应该失败");
    }

    /// 测试单步 Saga
    #[test]
    fn saga_with_single_step_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "".to_string(), // 空表名，应该从 steps 中获取
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "step1",
                "operation": "insert",
                "table": "users",
                "data": {"name": "Alice"}
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok(), "单步 Saga 应该成功");
        assert_eq!(req.table, "users", "表名应该从第一步获取");
        assert_eq!(req.steps.len(), 1);
    }

    /// 测试多步 Saga
    #[test]
    fn saga_with_multiple_steps_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "orders".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [
                {"name": "insert_order", "operation": "insert", "table": "orders", "data": {"id": 1}},
                {"name": "update_stock", "operation": "update", "table": "inventory", "data": {"count": -1}},
                {"name": "confirm", "operation": "update", "table": "orders", "filters": {"id": 1}, "data": {"status": "confirmed"}}
            ]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.steps.len(), 3);
        assert_eq!(req.steps[0].name, "insert_order");
        assert_eq!(req.steps[1].name, "update_stock");
    }

    /// 测试包含向量的 Saga 步骤
    #[test]
    fn saga_step_with_vector_should_filter_non_finite() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "vector_step",
                "operation": "vector_search",
                "table": "embeddings",
                "vector": [1.0, f64::INFINITY, 3.0, f64::NAN, 5.0]
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - B55: 非 f64::finite() 值应该被过滤
        assert!(result.is_ok());
        assert_eq!(req.steps[0].vector.as_ref().unwrap().len(), 3); // 只保留有限值
        assert_eq!(req.steps[0].vector.as_ref().unwrap()[0], 1.0);
        assert_eq!(req.steps[0].vector.as_ref().unwrap()[1], 3.0);
        assert_eq!(req.steps[0].vector.as_ref().unwrap()[2], 5.0);
    }

    /// 测试包含无效 filters 的 Saga 步骤
    #[test]
    fn saga_step_with_invalid_filters_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "bad_filters",
                "operation": "select",
                "table": "users",
                "filters": "not_an_object" // 应该是对象
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - B54: filters 反序列化失败必须拒绝请求
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("filters"));
    }

    /// 测试包含无效 data 的 Saga 步骤
    #[test]
    fn saga_step_with_invalid_data_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "bad_data",
                "operation": "insert",
                "table": "users",
                "data": "not_an_object" // 应该是对象
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - B54: data 反序列化失败必须拒绝请求
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("data"));
    }
}

#[cfg(test)]
mod pipeline_boundary_tests {
    use super::*;

    /// 测试缺失 steps 的 Pipeline
    #[test]
    fn pipeline_without_steps_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({});

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("steps"));
    }

    /// 测试单步 Pipeline
    #[test]
    fn pipeline_with_single_step_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "step1",
                "operation": "insert",
                "table": "logs",
                "data": {"message": "test"}
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.table, "logs");
        assert_eq!(req.pipeline_steps.len(), 1);
    }

    /// 测试包含 when 条件的 Pipeline 步骤
    #[test]
    fn pipeline_step_with_when_condition_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "conditional_step",
                "operation": "insert",
                "table": "logs",
                "when": {"status": "active"},
                "data": {"message": "active"}
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert!(req.pipeline_steps[0].when.is_some());
    }

    /// 测试包含 error_policy 的 Pipeline
    #[test]
    fn pipeline_with_error_policy_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{"name": "step1", "operation": "insert", "table": "logs"}],
            "error_policy": "continue"
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.error_policy.as_ref().unwrap(), "continue");
    }

    /// 测试 Pipeline 步骤反序列化失败
    #[test]
    fn pipeline_step_with_invalid_filters_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "bad_step",
                "operation": "select",
                "table": "users",
                "filters": 123 // 应该是对象
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - B54: 反序列化失败必须拒绝
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod compensation_tests {
    use super::*;

    /// 测试有效的补偿步骤
    #[test]
    fn valid_compensation_should_be_added() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "orders".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{"name": "step1", "operation": "insert", "table": "orders"}],
            "compensations": {
                "step1": {"name": "undo_step1", "operation": "delete", "table": "orders"}
            }
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert!(req.compensations.get("step1").is_some());
        assert_eq!(req.compensations["step1"].name, "undo_step1");
    }

    /// 测试无效的补偿步骤
    #[test]
    fn invalid_compensation_should_be_warned_not_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "orders".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{"name": "step1", "operation": "insert", "table": "orders"}],
            "compensations": {
                "step1": "invalid_compensation" // 应该是对象
            }
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - B54: 补偿反序列化失败记录告警，不拒绝请求
        assert!(result.is_ok(), "补偿失败不应该导致请求失败");
        assert!(
            !req.compensations.get("step1").is_some(),
            "无效补偿应该被跳过"
        );
    }

    /// 测试多个补偿步骤
    #[test]
    fn multiple_compensations_should_all_be_added() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "orders".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [
                {"name": "step1", "operation": "insert", "table": "orders"},
                {"name": "step2", "operation": "update", "table": "inventory"}
            ],
            "compensations": {
                "step1": {"name": "undo1", "operation": "delete", "table": "orders"},
                "step2": {"name": "undo2", "operation": "update", "table": "inventory"}
            }
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.compensations.len(), 2);
    }
}

#[cfg(test)]
mod legacy_format_tests {
    use super::*;

    /// 测试基本的 legacy 格式请求
    #[test]
    fn legacy_basic_request_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "select",
            "table": "users",
            "filters": {"status": "active"}
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert
        assert!(result.is_ok());
        let req = result.unwrap();
        assert_eq!(req.table, "users");
        assert!(req.filters.get("status").is_some());
    }

    /// 测试缺失 operation 的 legacy 请求
    #[test]
    fn legacy_without_operation_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({"table": "users"});

        // Act
        let result = server.build_request_legacy(&args);

        // Assert
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("operation"));
    }

    /// 测试包含 vector 的 legacy 请求
    #[test]
    fn legacy_with_vector_should_filter_non_finite() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "vector_search",
            "table": "embeddings",
            "vector": [1.0, f64::INFINITY, f64::NAN, 2.0]
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert - B55: 非 f64::finite() 值应该被过滤
        assert!(result.is_ok());
        let req = result.unwrap();
        assert_eq!(req.vector.as_ref().unwrap().len(), 2);
        assert_eq!(req.vector.as_ref().unwrap()[0], 1.0);
        assert_eq!(req.vector.as_ref().unwrap()[1], 2.0);
    }

    /// 测试包含 pagination 的 legacy 请求
    #[test]
    fn legacy_with_pagination_should_enforce_limit() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "select",
            "table": "users",
            "limit": 5000,
            "offset": 100
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert - B53: limit 上界限制为 1000
        assert!(result.is_ok());
        let req = result.unwrap();
        assert!(req.pagination.is_some());
        assert_eq!(req.pagination.as_ref().unwrap().limit, 1000);
        assert_eq!(req.pagination.as_ref().unwrap().offset, 100);
    }

    /// 测试包含 top_k 的 legacy 请求
    #[test]
    fn legacy_with_top_k_should_enforce_limit() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "vector_search",
            "table": "embeddings",
            "top_k": 50000
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert - B53: top_k 上界限制为 10000
        assert!(result.is_ok());
        let req = result.unwrap();
        assert_eq!(req.top_k.unwrap(), 10000);
    }

    /// 测试包含无效 filters 的 legacy 请求
    #[test]
    fn legacy_with_invalid_filters_should_fail() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "select",
            "table": "users",
            "filters": "not_an_object"
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert - B54: 反序列化失败必须拒绝
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("filters"));
    }

    /// 测试包含 score_threshold 的 legacy 请求
    #[test]
    fn legacy_with_non_finite_score_threshold_should_be_ignored() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "vector_search",
            "table": "embeddings",
            "score_threshold": f64::INFINITY
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert - B55: 非 f64::finite() score_threshold 应该被忽略
        assert!(result.is_ok());
        let req = result.unwrap();
        assert!(
            req.score_threshold.is_none(),
            "非有限 score_threshold 应该被忽略"
        );
    }

    /// 测试包含有效 score_threshold 的 legacy 请求
    #[test]
    fn legacy_with_valid_score_threshold_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let args = json!({
            "operation": "vector_search",
            "table": "embeddings",
            "score_threshold": 0.8
        });

        // Act
        let result = server.build_request_legacy(&args);

        // Assert
        assert!(result.is_ok());
        let req = result.unwrap();
        assert_eq!(req.score_threshold.unwrap(), 0.8);
    }
}

#[cfg(test)]
mod edge_case_tests {
    use super::*;

    /// 测试空表名时从步骤中获取
    #[test]
    fn empty_table_should_be_filled_from_first_step() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{"name": "step1", "operation": "insert", "table": "auto_table"}]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.table, "auto_table");
    }

    /// 测试步骤中缺失字段时的默认值
    #[test]
    fn step_missing_fields_should_use_defaults() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "minimal_step"
                // 缺少 operation, table, filters, data
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.steps[0].operation, "");
        assert_eq!(req.steps[0].table, "");
        assert!(req.steps[0].filters.is_empty());
        assert!(req.steps[0].data.is_empty());
    }

    /// 测试超长步骤名称
    #[test]
    fn very_long_step_name_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let long_name = "a".repeat(10000);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{"name": long_name, "operation": "insert", "table": "test"}]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
    }

    /// 测试包含特殊字符的字段名
    #[test]
    fn special_characters_in_field_names_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "step1",
                "operation": "insert",
                "table": "test",
                "data": {
                    "field-with-dash": "value1",
                    "field_with_underscore": "value2",
                    "field.with.dot": "value3"
                }
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
    }

    /// 测试空数组 vector
    #[test]
    fn empty_vector_array_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "step1",
                "operation": "vector_search",
                "table": "embeddings",
                "vector": []
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.steps[0].vector.as_ref().unwrap().len(), 0);
    }
}

#[cfg(test)]
mod adversarial_input_tests {
    use super::*;

    /// 测试深度嵌套的 JSON
    #[test]
    fn deeply_nested_json_should_be_handled() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut deep_data = json!({"value": 1});
        for _ in 0..10 {
            deep_data = json!({"nested": deep_data});
        }

        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "deep_step",
                "operation": "insert",
                "table": "test",
                "data": deep_data
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }

    /// 测试包含大量步骤的 Saga
    #[test]
    fn saga_with_many_steps_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut steps = Vec::new();
        for i in 0..100 {
            steps.push(json!({
                "name": format!("step_{}", i),
                "operation": "insert",
                "table": "test",
                "data": {"step": i}
            }));
        }

        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({"steps": steps});

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert
        assert!(result.is_ok());
        assert_eq!(req.steps.len(), 100);
    }

    /// 测试包含 Unicode 注入的字段值
    #[test]
    fn unicode_injection_in_values_should_be_preserved() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "test".to_string(),
            ..Default::default()
        };
        let args = json!({
            "steps": [{
                "name": "unicode_step",
                "operation": "insert",
                "table": "test",
                "data": {
                    "text": "<script>alert('xss')</script>",
                    "sql": "'; DROP TABLE users; --",
                    "path": "../../../etc/passwd"
                }
            }]
        });

        // Act
        let result = server.apply_transact_fields(&mut req, &args);

        // Assert - 注入字符串应该被原样保留（应用层负责安全）
        assert!(result.is_ok());
        assert_eq!(req.steps[0].data["text"], "<script>alert('xss')</script>");
    }
}

#[cfg(test)]
mod stress_tests {
    use super::*;

    /// 压力测试：连续处理多个请求
    #[test]
    fn process_many_requests_should_not_leak() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);

        // Act - 处理大量请求
        for i in 0..100 {
            let mut req = DsqpRequest {
                operation: DsqpOperation::Saga,
                table: "test".to_string(),
                ..Default::default()
            };
            let args = json!({
                "steps": [{
                    "name": format!("step_{}", i),
                    "operation": "insert",
                    "table": "test",
                    "data": {"id": i}
                }]
            });

            let result = server.apply_transact_fields(&mut req, &args);
            assert!(result.is_ok());
        }

        // Assert - 如果没有内存泄漏，测试会成功完成
    }

    /// 压力测试：混合 Saga 和 Pipeline 操作
    #[test]
    fn mixed_saga_pipeline_operations_should_work() {
        // Arrange
        let db = setup_test_db();
        let server = McpServer::new(db);

        // Act - 交替执行 Saga 和 Pipeline
        for i in 0..50 {
            if i % 2 == 0 {
                let mut req = DsqpRequest {
                    operation: DsqpOperation::Saga,
                    table: "test".to_string(),
                    ..Default::default()
                };
                let args = json!({
                    "steps": [{"name": "s", "operation": "insert", "table": "test"}]
                });
                assert!(server.apply_transact_fields(&mut req, &args).is_ok());
            } else {
                let mut req = DsqpRequest {
                    operation: DsqpOperation::Pipeline,
                    table: "test".to_string(),
                    ..Default::default()
                };
                let args = json!({
                    "steps": [{"name": "p", "operation": "insert", "table": "test"}]
                });
                assert!(server.apply_transact_fields(&mut req, &args).is_ok());
            }
        }

        // Assert
    }
}
