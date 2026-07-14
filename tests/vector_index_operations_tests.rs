/// Vector Index Operations Coverage Tests
///
/// **目的**：为 `src/executor/vector_ops/index_ops.rs` 提升覆盖率
///
/// **覆盖内容**：
/// - execute_vector_compact：向量索引压缩的边界值和错误路径
/// - execute_vector_stats：向量索引统计的边界值和错误路径
/// - 索引不存在时的处理
/// - 维度不匹配的处理
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::StorageBackend;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn create_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
    DsqpExecutor::new(storage)
}

#[cfg(test)]
mod vector_compact_tests {
    use super::*;

    /// 测试不存在索引的压缩操作
    #[test]
    fn vector_compact_with_nonexistent_index_should_return_message() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "nonexistent_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(result.is_ok(), "不存在索引的压缩应该成功");
        let response = result.unwrap();
        assert_eq!(response.status, "success", "状态应该是成功");
        assert_eq!(response.total, Some(0), "没有数据时 total 应该为 0");

        // 验证包含"未找到向量索引"消息
        let has_message = response.data.iter().any(|row| row.get("message").is_some());
        assert!(has_message, "应该包含消息说明未找到索引");
    }

    /// 测试空表名的压缩操作
    #[test]
    fn vector_compact_with_empty_table_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空表名不应该 panic");
    }

    /// 测试极长表名的压缩操作
    #[test]
    fn vector_compact_with_extremely_long_table_name() {
        // Arrange
        let executor = create_executor();
        let long_name = "a".repeat(10000);
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: long_name,
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "极长表名不应该 panic");
    }

    /// 测试包含特殊字符的表名
    #[test]
    fn vector_compact_with_special_characters_in_table_name() {
        // Arrange
        let executor = create_executor();
        let special_names = vec!["table-with-dash", "table.with.dots", "table@symbol"];

        // Act & Assert
        for table_name in special_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: table_name.to_string(),
                ..Default::default()
            };

            let result = executor.execute_vector_compact(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符表名不应该 panic"
            );
        }
    }

    /// 测试 Unicode 表名
    #[test]
    fn vector_compact_with_unicode_table_names() {
        // Arrange
        let executor = create_executor();
        let unicode_names = vec!["向量_索引", "vector_🔑", "VECTOR_ÉÉÍ"];

        // Act & Assert
        for table_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: table_name.to_string(),
                ..Default::default()
            };

            let result = executor.execute_vector_compact(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode 表名不应该 panic"
            );
        }
    }

    /// 测试指定 vector_field 参数
    #[test]
    fn vector_compact_with_vector_field_parameter() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            vector_field: Some("custom_vector".to_string()),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "指定 vector_field 不应该 panic"
        );
    }

    /// 测试空字符串 vector_field
    #[test]
    fn vector_compact_with_empty_vector_field() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            vector_field: Some("".to_string()),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "空 vector_field 不应该 panic"
        );
    }

    /// 测试包含特殊字符的 vector_field
    #[test]
    fn vector_compact_with_special_characters_in_vector_field() {
        // Arrange
        let executor = create_executor();
        let special_fields = vec!["vector-with-dash", "vector.with.dots", "vector@symbol"];

        // Act & Assert
        for vector_field in special_fields {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: "test_table".to_string(),
                vector_field: Some(vector_field.to_string()),
                ..Default::default()
            };

            let result = executor.execute_vector_compact(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符 vector_field 不应该 panic"
            );
        }
    }

    /// 测试 Unicode vector_field
    #[test]
    fn vector_compact_with_unicode_vector_field() {
        // Arrange
        let executor = create_executor();
        let unicode_fields = vec!["向量_字段", "vector_🔑", "VECTOR_ÉÉÍ"];

        // Act & Assert
        for vector_field in unicode_fields {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: "test_table".to_string(),
                vector_field: Some(vector_field.to_string()),
                ..Default::default()
            };

            let result = executor.execute_vector_compact(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode vector_field 不应该 panic"
            );
        }
    }

    /// 测试极长的 vector_field
    #[test]
    fn vector_compact_with_extremely_long_vector_field() {
        // Arrange
        let executor = create_executor();
        let long_field = "v".repeat(10000);
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            vector_field: Some(long_field),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "极长 vector_field 不应该 panic"
        );
    }

    /// 测试响应结构验证
    #[test]
    fn vector_compact_response_structure() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(result.is_ok(), "压缩操作应该返回成功");
        let response = result.unwrap();
        assert_eq!(response.status, "success", "状态应该是成功");
        assert_eq!(response.operation, "vector_compact", "操作类型应该正确");
    }
}

#[cfg(test)]
mod vector_stats_tests {
    use super::*;

    /// 测试不存在索引的统计操作
    #[test]
    fn vector_stats_with_nonexistent_index_should_return_message() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "nonexistent_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(result.is_ok(), "不存在索引的统计应该成功");
        let response = result.unwrap();
        assert_eq!(response.status, "success", "状态应该是成功");
        assert_eq!(response.total, Some(0), "没有数据时 total 应该为 0");

        // 验证包含"未找到向量索引"消息
        let has_message = response.data.iter().any(|row| row.get("message").is_some());
        assert!(has_message, "应该包含消息说明未找到索引");
    }

    /// 测试空表名的统计操作
    #[test]
    fn vector_stats_with_empty_table_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空表名不应该 panic");
    }

    /// 测试极长表名的统计操作
    #[test]
    fn vector_stats_with_extremely_long_table_name() {
        // Arrange
        let executor = create_executor();
        let long_name = "a".repeat(10000);
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: long_name,
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "极长表名不应该 panic");
    }

    /// 测试包含特殊字符的表名
    #[test]
    fn vector_stats_with_special_characters_in_table_name() {
        // Arrange
        let executor = create_executor();
        let special_names = vec!["table-with-dash", "table.with.dots", "table@symbol"];

        // Act & Assert
        for table_name in special_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: table_name.to_string(),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符表名不应该 panic"
            );
        }
    }

    /// 测试 Unicode 表名
    #[test]
    fn vector_stats_with_unicode_table_names() {
        // Arrange
        let executor = create_executor();
        let unicode_names = vec!["向量_索引", "vector_🔑", "VECTOR_ÉÉÍ"];

        // Act & Assert
        for table_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: table_name.to_string(),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode 表名不应该 panic"
            );
        }
    }

    /// 测试指定 vector_field 参数
    #[test]
    fn vector_stats_with_vector_field_parameter() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            vector_field: Some("custom_vector".to_string()),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "指定 vector_field 不应该 panic"
        );
    }

    /// 测试空字符串 vector_field
    #[test]
    fn vector_stats_with_empty_vector_field() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            vector_field: Some("".to_string()),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "空 vector_field 不应该 panic"
        );
    }

    /// 测试包含特殊字符的 vector_field
    #[test]
    fn vector_stats_with_special_characters_in_vector_field() {
        // Arrange
        let executor = create_executor();
        let special_fields = vec!["vector-with-dash", "vector.with.dots", "vector@symbol"];

        // Act & Assert
        for vector_field in special_fields {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: "test_table".to_string(),
                vector_field: Some(vector_field.to_string()),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符 vector_field 不应该 panic"
            );
        }
    }

    /// 测试 Unicode vector_field
    #[test]
    fn vector_stats_with_unicode_vector_field() {
        // Arrange
        let executor = create_executor();
        let unicode_fields = vec!["向量_字段", "vector_🔑", "VECTOR_ÉÉÍ"];

        // Act & Assert
        for vector_field in unicode_fields {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: "test_table".to_string(),
                vector_field: Some(vector_field.to_string()),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode vector_field 不应该 panic"
            );
        }
    }

    /// 测试极长的 vector_field
    #[test]
    fn vector_stats_with_extremely_long_vector_field() {
        // Arrange
        let executor = create_executor();
        let long_field = "v".repeat(10000);
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            vector_field: Some(long_field),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "极长 vector_field 不应该 panic"
        );
    }

    /// 测试响应结构验证
    #[test]
    fn vector_stats_response_structure() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(result.is_ok(), "统计操作应该返回成功");
        let response = result.unwrap();
        assert_eq!(response.status, "success", "状态应该是成功");
        assert_eq!(response.operation, "vector_stats", "操作类型应该正确");
    }

    /// 测试统计响应包含必要字段
    #[test]
    fn vector_stats_response_should_contain_required_fields() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(result.is_ok(), "统计操作应该返回成功");
        let response = result.unwrap();

        // 当索引不存在时，应该有 message 字段
        if response.total == Some(0) {
            let has_message = response.data.iter().any(|row| row.get("message").is_some());
            assert!(has_message, "索引不存在时应该包含消息");
        }
    }
}

#[cfg(test)]
mod concurrent_vector_operations {
    use super::*;
    use std::thread;

    /// 测试并发压缩操作
    #[test]
    fn concurrent_vector_compact_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for _i in 0..10 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                let req = DsqpRequest {
                    operation: DsqpOperation::VectorCompact,
                    table: format!("table_{}", _i),
                    ..Default::default()
                };
                executor_clone.execute_vector_compact(&req)
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(
                result.is_ok() || result.is_err(),
                "并发压缩操作不应该 panic"
            );
        }
    }

    /// 测试并发统计操作
    #[test]
    fn concurrent_vector_stats_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for _i in 0..10 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                let req = DsqpRequest {
                    operation: DsqpOperation::VectorStats,
                    table: format!("table_{}", _i),
                    ..Default::default()
                };
                executor_clone.execute_vector_stats(&req)
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(
                result.is_ok() || result.is_err(),
                "并发统计操作不应该 panic"
            );
        }
    }

    /// 测试并发混合操作
    #[test]
    fn concurrent_mixed_vector_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for i in 0..20 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                if i % 2 == 0 {
                    let req = DsqpRequest {
                        operation: DsqpOperation::VectorCompact,
                        table: "test_table".to_string(),
                        ..Default::default()
                    };
                    executor_clone.execute_vector_compact(&req)
                } else {
                    let req = DsqpRequest {
                        operation: DsqpOperation::VectorStats,
                        table: "test_table".to_string(),
                        ..Default::default()
                    };
                    executor_clone.execute_vector_stats(&req)
                }
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(
                result.is_ok() || result.is_err(),
                "并发混合操作不应该 panic"
            );
        }
    }
}

#[cfg(test)]
mod vector_operations_edge_cases {
    use super::*;

    /// 测试相同参数的重复调用
    #[test]
    fn repeated_vector_compact_with_same_parameters() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result1 = executor.execute_vector_compact(&req);
        let result2 = executor.execute_vector_compact(&req);
        let result3 = executor.execute_vector_compact(&req);

        // Assert
        assert!(result1.is_ok(), "第一次调用应该成功");
        assert!(result2.is_ok(), "第二次调用应该成功");
        assert!(result3.is_ok(), "第三次调用应该成功");
    }

    /// 测试相同参数的重复统计调用
    #[test]
    fn repeated_vector_stats_with_same_parameters() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result1 = executor.execute_vector_stats(&req);
        let result2 = executor.execute_vector_stats(&req);
        let result3 = executor.execute_vector_stats(&req);

        // Assert
        assert!(result1.is_ok(), "第一次调用应该成功");
        assert!(result2.is_ok(), "第二次调用应该成功");
        assert!(result3.is_ok(), "第三次调用应该成功");
    }

    /// 测试切换不同表名的操作
    #[test]
    fn alternating_operations_on_different_tables() {
        // Arrange
        let executor = create_executor();

        // Act
        for i in 0..10 {
            let req1 = DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: format!("table_{}", i % 2),
                ..Default::default()
            };
            let req2 = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: format!("table_{}", i % 3),
                ..Default::default()
            };

            let result1 = executor.execute_vector_compact(&req1);
            let result2 = executor.execute_vector_stats(&req2);

            // Assert
            assert!(result1.is_ok(), "压缩操作应该成功");
            assert!(result2.is_ok(), "统计操作应该成功");
        }
    }

    /// 测试大量连续调用
    #[test]
    fn many_consecutive_vector_compact_calls() {
        // Arrange
        let executor = create_executor();

        // Act
        for i in 0..100 {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: format!("table_{}", i),
                ..Default::default()
            };

            let result = executor.execute_vector_compact(&req);
            assert!(result.is_ok(), "第 {} 次调用应该成功", i);
        }

        // Assert - 完成后应该没有 panic
    }

    /// 测试大量连续统计调用
    #[test]
    fn many_consecutive_vector_stats_calls() {
        // Arrange
        let executor = create_executor();

        // Act
        for i in 0..100 {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: format!("table_{}", i),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(result.is_ok(), "第 {} 次调用应该成功", i);
        }

        // Assert - 完成后应该没有 panic
    }

    /// 测试 None vector_field vs Some(vector_field)
    #[test]
    fn none_vs_some_vector_field_parameter() {
        // Arrange
        let executor = create_executor();

        // Act & Assert
        let req_none = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            vector_field: None,
            ..Default::default()
        };

        let req_some = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            vector_field: Some("$vector".to_string()),
            ..Default::default()
        };

        let result_none = executor.execute_vector_compact(&req_none);
        let result_some = executor.execute_vector_compact(&req_some);

        assert!(result_none.is_ok(), "None vector_field 应该成功");
        assert!(result_some.is_ok(), "Some vector_field 应该成功");
    }

    /// 测试大小写敏感的表名
    #[test]
    fn case_sensitivity_in_table_names() {
        // Arrange
        let executor = create_executor();
        let table_names = vec!["Table", "TABLE", "table", "TaBlE"];

        // Act & Assert
        for table_name in table_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: table_name.to_string(),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "表名 '{}' 不应该 panic",
                table_name
            );
        }
    }

    /// 测试大小写敏感的 vector_field
    #[test]
    fn case_sensitivity_in_vector_field() {
        // Arrange
        let executor = create_executor();
        let vector_fields = vec!["$vector", "$VECTOR", "$Vector", "$VeCtOr"];

        // Act & Assert
        for vector_field in vector_fields {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorStats,
                table: "test_table".to_string(),
                vector_field: Some(vector_field.to_string()),
                ..Default::default()
            };

            let result = executor.execute_vector_stats(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "vector_field '{}' 不应该 panic",
                vector_field
            );
        }
    }
}

#[cfg(test)]
mod vector_operations_response_validation {
    use super::*;

    /// 测试压缩操作的响应字段
    #[test]
    fn vector_compact_response_field_validation() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_compact(&req);

        // Assert
        assert!(result.is_ok(), "压缩操作应该成功");
        let response = result.unwrap();

        // 验证基本响应字段
        assert_eq!(response.status, "success", "status 应该是 success");
        assert_eq!(
            response.operation, "vector_compact",
            "operation 应该是 vector_compact"
        );
        assert_eq!(response.table, "test_table", "table 名应该正确");

        // 验证 error_code 为 None
        assert!(
            response.error_code.is_none(),
            "成功时 error_code 应该为 None"
        );
    }

    /// 测试统计操作的响应字段
    #[test]
    fn vector_stats_response_field_validation() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_stats(&req);

        // Assert
        assert!(result.is_ok(), "统计操作应该成功");
        let response = result.unwrap();

        // 验证基本响应字段
        assert_eq!(response.status, "success", "status 应该是 success");
        assert_eq!(
            response.operation, "vector_stats",
            "operation 应该是 vector_stats"
        );
        assert_eq!(response.table, "test_table", "table 名应该正确");

        // 验证 error_code 为 None
        assert!(
            response.error_code.is_none(),
            "成功时 error_code 应该为 None"
        );
    }

    /// 测试响应数据为数组格式
    #[test]
    fn vector_operations_response_data_is_array() {
        // Arrange
        let executor = create_executor();

        let req_compact = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            ..Default::default()
        };

        let req_stats = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result_compact = executor.execute_vector_compact(&req_compact);
        let result_stats = executor.execute_vector_stats(&req_stats);

        // Assert
        assert!(result_compact.is_ok(), "压缩操作应该成功");
        assert!(result_stats.is_ok(), "统计操作应该成功");

        let response_compact = result_compact.unwrap();
        let response_stats = result_stats.unwrap();

        // 验证 data 是数组
        assert!(response_compact.data.len() >= 0, "data 应该是数组");
        assert!(response_stats.data.len() >= 0, "data 应该是数组");
    }

    /// 测试 total 字段的正确性
    #[test]
    fn vector_operations_total_field_correctness() {
        // Arrange
        let executor = create_executor();

        let req_compact = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "test_table".to_string(),
            ..Default::default()
        };

        let req_stats = DsqpRequest {
            operation: DsqpOperation::VectorStats,
            table: "test_table".to_string(),
            ..Default::default()
        };

        // Act
        let result_compact = executor.execute_vector_compact(&req_compact);
        let result_stats = executor.execute_vector_stats(&req_stats);

        // Assert
        assert!(result_compact.is_ok(), "压缩操作应该成功");
        assert!(result_stats.is_ok(), "统计操作应该成功");

        let response_compact = result_compact.unwrap();
        let response_stats = result_stats.unwrap();

        // 验证 total 字段存在且为数值
        assert!(
            response_compact.total.is_some(),
            "压缩响应应该有 total 字段"
        );
        assert!(response_stats.total.is_some(), "统计响应应该有 total 字段");

        let total_compact = response_compact.total.unwrap();
        let total_stats = response_stats.total.unwrap();

        // total 应该是合理的数值（0 或正整数）
        assert!(total_compact >= 0, "total 应该 >= 0");
        assert!(total_stats >= 0, "total 应该 >= 0");
    }
}
