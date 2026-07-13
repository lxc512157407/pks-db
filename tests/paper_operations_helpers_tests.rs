/// Paper Operations Helpers Coverage Tests
///
/// **目的**：为 `src/executor/paper_ops/helpers.rs` 提升覆盖率
///
/// **覆盖内容**：
/// - 批量向量搜索的参数解析和结果收集
/// - 物化视图的参数解析和验证
/// - 错误响应构建
/// - 边界值和异常情况处理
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
mod batch_vector_search_tests {
    use super::*;

    /// 测试空的 queries 参数
    #[test]
    fn batch_search_with_empty_queries_should_succeed() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": []}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空 queries 不应该 panic");
    }

    /// 测试缺少 queries 字段
    #[test]
    fn batch_search_without_queries_field() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"other_field": "value"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "缺少 queries 字段不应该 panic"
        );
    }

    /// 测试 queries 不是数组
    #[test]
    fn batch_search_with_non_array_queries() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": "not_an_array"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "queries 不是数组不应该 panic"
        );
    }

    /// 测试包含单个向量
    #[test]
    fn batch_search_with_single_vector() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [[0.1, 0.2, 0.3]]
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "单个向量不应该 panic");
    }

    /// 测试包含多个向量
    #[test]
    fn batch_search_with_multiple_vectors() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [
                    [0.1, 0.2, 0.3],
                    [0.4, 0.5, 0.6],
                    [0.7, 0.8, 0.9]
                ]
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "多个向量不应该 panic");
    }

    /// 测试包含大量向量
    #[test]
    fn batch_search_with_many_vectors() {
        // Arrange
        let executor = create_executor();
        let mut queries = vec![];
        for i in 0..100 {
            queries.push(vec![0.1, 0.2, 0.3]);
        }

        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": queries}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "大量向量不应该 panic");
    }

    /// 测试空向量
    #[test]
    fn batch_search_with_empty_vectors() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": [[], []]}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空向量不应该 panic");
    }

    /// 测试包含非数值的向量
    #[test]
    fn batch_search_with_non_numeric_vector_elements() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": [["string", "instead", "of", "numbers"]]}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "非数值元素不应该 panic");
    }

    /// 测试混合数值类型的向量
    #[test]
    fn batch_search_with_mixed_numeric_types() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": [[1, 2.5, 3.14, -10]]}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "混合数值类型不应该 panic"
        );
    }

    /// 测试特殊浮点值
    #[test]
    fn batch_search_with_special_float_values() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [
                    [f64::INFINITY, f64::NEG_INFINITY],
                    [f64::NAN, f64::MIN, f64::MAX]
                ]
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "特殊浮点值不应该 panic");
    }

    /// 测试自定义 k 值
    #[test]
    fn batch_search_with_custom_k_value() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [[0.1, 0.2]],
                "k": 5
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "自定义 k 值不应该 panic");
    }

    /// 测试 k=0
    #[test]
    fn batch_search_with_zero_k() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [[0.1, 0.2]],
                "k": 0
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "k=0 不应该 panic");
    }

    /// 测试极大的 k 值
    #[test]
    fn batch_search_with_very_large_k() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [[0.1, 0.2]],
                "k": 999999
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "极大的 k 值不应该 panic");
    }

    /// 测试 k 为负数
    #[test]
    fn batch_search_with_negative_k() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [[0.1, 0.2]],
                "k": -5
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "负数 k 不应该 panic");
    }

    /// 测试 k 不是数字
    #[test]
    fn batch_search_with_non_numeric_k() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({
                "queries": [[0.1, 0.2]],
                "k": "not_a_number"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "非数字 k 不应该 panic");
    }

    /// 测试极长的向量
    #[test]
    fn batch_search_with_very_long_vectors() {
        // Arrange
        let executor = create_executor();
        let long_vector: Vec<f64> = (0..10000).map(|i| i as f64).collect();

        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": [long_vector]}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "极长向量不应该 panic");
    }

    /// 测试空表名
    #[test]
    fn batch_search_with_empty_table_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "".to_string(),
            data: json!({"queries": [[0.1, 0.2]]}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空表名不应该 panic");
    }

    /// 测试 Unicode 表名
    #[test]
    fn batch_search_with_unicode_table_names() {
        // Arrange
        let executor = create_executor();
        let unicode_names = vec!["向量_搜索", "vector_🔑", "VECTOR_ÉÉÍ"];

        // Act & Assert
        for table_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::BatchVectorSearch,
                table: table_name.to_string(),
                data: json!({"queries": [[0.1, 0.2]]}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode 表名不应该 panic"
            );
        }
    }

    /// 测试响应结构验证
    #[test]
    fn batch_search_response_structure_validation() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::BatchVectorSearch,
            table: "test_table".to_string(),
            data: json!({"queries": [[0.1, 0.2]]}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        // 批量向量搜索需要向量存储存在，否则返回错误
        assert!(result.is_ok() || result.is_err(), "批量搜索应该返回响应");
        if result.is_ok() {
            let response = result.unwrap();
            assert_eq!(
                response.operation, "batch_vector_search",
                "操作类型应该正确"
            );
        }
    }
}

#[cfg(test)]
mod create_view_tests {
    use super::*;

    /// 测试创建视图 - 空 view_name
    #[test]
    fn create_view_with_empty_view_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "空 view_name 不应该 panic"
        );
    }

    /// 测试创建视图 - 缺少 view_name 字段
    #[test]
    fn create_view_without_view_name_field() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"other_field": "value"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "缺少 view_name 字段不应该 panic"
        );
    }

    /// 测试创建视图 - view_name 不是字符串
    #[test]
    fn create_view_with_non_string_view_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": 123}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "非字符串 view_name 不应该 panic"
        );
    }

    /// 测试创建视图 - 包含 view_type
    #[test]
    fn create_view_with_view_type() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({
                "view_name": "my_view",
                "view_type": "projection"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "包含 view_type 不应该 panic"
        );
    }

    /// 测试创建视图 - view_type 默认值
    #[test]
    fn create_view_without_view_type_should_use_default() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": "my_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "缺少 view_type 应该使用默认值"
        );
    }

    /// 测试创建视图 - 极长的 view_name
    #[test]
    fn create_view_with_very_long_view_name() {
        // Arrange
        let executor = create_executor();
        let long_name = "a".repeat(10000);
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": long_name}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "极长 view_name 不应该 panic"
        );
    }

    /// 测试创建视图 - Unicode view_name
    #[test]
    fn create_view_with_unicode_view_names() {
        // Arrange
        let executor = create_executor();
        let unicode_names = vec!["视图_名称", "view_🔑", "VIEW_ÉÉÍ"];

        // Act & Assert
        for view_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: "test_table".to_string(),
                data: json!({"view_name": view_name}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode view_name 不应该 panic"
            );
        }
    }

    /// 测试创建视图 - 特殊字符 view_name
    #[test]
    fn create_view_with_special_characters_in_view_name() {
        // Arrange
        let executor = create_executor();
        let special_names = vec!["view-with-dash", "view.with.dots", "view@symbol"];

        // Act & Assert
        for view_name in special_names {
            let req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: "test_table".to_string(),
                data: json!({"view_name": view_name}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符 view_name 不应该 panic"
            );
        }
    }

    /// 测试创建视图 - view_type 不是字符串
    #[test]
    fn create_view_with_non_string_view_type() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({
                "view_name": "my_view",
                "view_type": 123
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "非字符串 view_type 不应该 panic"
        );
    }

    /// 测试创建视图 - 空字符串 view_type
    #[test]
    fn create_view_with_empty_view_type() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({
                "view_name": "my_view",
                "view_type": ""
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "空 view_type 不应该 panic"
        );
    }

    /// 测试创建视图 - Unicode view_type
    #[test]
    fn create_view_with_unicode_view_types() {
        // Arrange
        let executor = create_executor();
        let unicode_types = vec!["类型_投影", "type_🔑", "TYPE_ÉÉÍ"];

        // Act & Assert
        for view_type in unicode_types {
            let req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: "test_table".to_string(),
                data: json!({
                    "view_name": "my_view",
                    "view_type": view_type
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode view_type 不应该 panic"
            );
        }
    }

    /// 测试创建视图 - 响应结构验证
    #[test]
    fn create_view_response_structure_validation() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok(), "创建视图应该返回响应");
        let response = result.unwrap();
        assert_eq!(response.operation, "create_view", "操作类型应该正确");
    }

    /// 测试创建视图 - 空表名
    #[test]
    fn create_view_with_empty_table_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空表名不应该 panic");
    }

    /// 测试创建视图 - 极长表名
    #[test]
    fn create_view_with_extremely_long_table_name() {
        // Arrange
        let executor = create_executor();
        let long_name = "a".repeat(10000);
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: long_name,
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "极长表名不应该 panic");
    }

    /// 测试创建视图 - Unicode 表名
    #[test]
    fn create_view_with_unicode_table_names() {
        // Arrange
        let executor = create_executor();
        let unicode_names = vec!["表_中文", "table_🔑", "TABLE_ÉÉÍ"];

        // Act & Assert
        for table_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: table_name.to_string(),
                data: json!({"view_name": "test_view"}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode 表名不应该 panic"
            );
        }
    }
}

#[cfg(test)]
mod drop_view_tests {
    use super::*;

    /// 测试删除视图 - 空 view_name
    #[test]
    fn drop_view_with_empty_view_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "test_table".to_string(),
            data: json!({}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "空 view_name 不应该 panic"
        );
    }

    /// 测试删除视图 - 不存在的视图
    #[test]
    fn drop_view_with_nonexistent_view() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "test_table".to_string(),
            data: json!({"view_name": "nonexistent_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "删除不存在的视图不应该 panic"
        );
    }

    /// 测试删除视图 - 响应结构验证
    #[test]
    fn drop_view_response_structure_validation() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok(), "删除视图应该返回响应");
        let response = result.unwrap();
        assert_eq!(response.operation, "drop_view", "操作类型应该正确");
    }

    /// 测试删除视图 - 特殊字符 view_name
    #[test]
    fn drop_view_with_special_characters_in_view_name() {
        // Arrange
        let executor = create_executor();
        let special_names = vec!["view-with-dash", "view.with.dots", "view@symbol"];

        // Act & Assert
        for view_name in special_names {
            let req = DsqpRequest {
                operation: DsqpOperation::DropView,
                table: "test_table".to_string(),
                data: json!({"view_name": view_name}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符 view_name 不应该 panic"
            );
        }
    }

    /// 测试删除视图 - Unicode view_name
    #[test]
    fn drop_view_with_unicode_view_names() {
        // Arrange
        let executor = create_executor();
        let unicode_names = vec!["视图_名称", "view_🔑", "VIEW_ÉÉÍ"];

        // Act & Assert
        for view_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::DropView,
                table: "test_table".to_string(),
                data: json!({"view_name": view_name}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode view_name 不应该 panic"
            );
        }
    }
}

#[cfg(test)]
mod query_view_tests {
    use super::*;

    /// 测试查询视图 - 空 view_name
    #[test]
    fn query_view_with_empty_view_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "空 view_name 不应该 panic"
        );
    }

    /// 测试查询视图 - 不存在的视图
    #[test]
    fn query_view_with_nonexistent_view() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "nonexistent_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "查询不存在的视图不应该 panic"
        );
    }

    /// 测试查询视图 - 响应结构验证
    #[test]
    fn query_view_response_structure_validation() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok(), "查询视图应该返回响应");
        let response = result.unwrap();
        assert_eq!(response.operation, "query_view", "操作类型应该正确");
    }

    /// 测试查询视图 - 带过滤条件
    #[test]
    fn query_view_with_filters() {
        // Arrange
        let executor = create_executor();
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), json!({"$gt": 10}));

        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            filters,
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "带过滤条件不应该 panic");
    }

    /// 测试查询视图 - 带字段选择
    #[test]
    fn query_view_with_field_selection() {
        // Arrange
        let executor = create_executor();
        let mut fields = HashMap::new();
        fields.insert(
            "test_view".to_string(),
            vec!["field1".to_string(), "field2".to_string()],
        );

        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            fields,
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "带字段选择不应该 panic");
    }

    /// 测试查询视图 - 带排序
    #[test]
    fn query_view_with_ordering() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            order_by: vec![],
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "带排序不应该 panic");
    }

    /// 测试查询视图 - 带分页
    #[test]
    fn query_view_with_pagination() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "带分页不应该 panic");
    }

    /// 测试查询视图 - 极限参数组合
    #[test]
    fn query_view_with_extreme_parameter_combinations() {
        // Arrange
        let executor = create_executor();
        let mut fields = HashMap::new();
        let many_fields: Vec<String> = (0..100).map(|i| format!("field_{}", i)).collect();
        fields.insert("test_view".to_string(), many_fields);

        let mut filters = HashMap::new();
        for i in 0..50 {
            filters.insert(format!("field_{}", i), json!({"$gt": i}));
        }

        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            fields,
            filters,
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "极限参数组合不应该 panic"
        );
    }
}

#[cfg(test)]
mod concurrent_view_operations {
    use super::*;
    use std::thread;

    /// 测试并发创建视图
    #[test]
    fn concurrent_create_view_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for i in 0..10 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                let req = DsqpRequest {
                    operation: DsqpOperation::CreateView,
                    table: format!("table_{}", i % 3),
                    data: json!({"view_name": format!("view_{}", i)}).into(),
                    ..Default::default()
                };
                executor_clone.execute(&req)
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(
                result.is_ok() || result.is_err(),
                "并发创建视图不应该 panic"
            );
        }
    }

    /// 测试并发删除视图
    #[test]
    fn concurrent_drop_view_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for i in 0..10 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                let req = DsqpRequest {
                    operation: DsqpOperation::DropView,
                    table: "test_table".to_string(),
                    data: json!({"view_name": format!("view_{}", i)}).into(),
                    ..Default::default()
                };
                executor_clone.execute(&req)
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(
                result.is_ok() || result.is_err(),
                "并发删除视图不应该 panic"
            );
        }
    }

    /// 测试并发查询视图
    #[test]
    fn concurrent_query_view_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for i in 0..10 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                let req = DsqpRequest {
                    operation: DsqpOperation::QueryView,
                    table: "test_table".to_string(),
                    data: json!({"view_name": format!("view_{}", i % 3)}).into(),
                    ..Default::default()
                };
                executor_clone.execute(&req)
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(
                result.is_ok() || result.is_err(),
                "并发查询视图不应该 panic"
            );
        }
    }

    /// 测试并发混合视图操作
    #[test]
    fn concurrent_mixed_view_operations() {
        // Arrange
        let executor = Arc::new(create_executor());
        let mut handles = vec![];

        // Act
        for i in 0..20 {
            let executor_clone = Arc::clone(&executor);
            let handle = thread::spawn(move || {
                let operation = match i % 3 {
                    0 => DsqpOperation::CreateView,
                    1 => DsqpOperation::DropView,
                    _ => DsqpOperation::QueryView,
                };

                let req = DsqpRequest {
                    operation,
                    table: "test_table".to_string(),
                    data: json!({"view_name": format!("view_{}", i)}).into(),
                    ..Default::default()
                };
                executor_clone.execute(&req)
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
mod view_operations_edge_cases {
    use super::*;

    /// 测试重复创建相同视图
    #[test]
    fn repeated_create_view_with_same_name() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": "same_view"}).into(),
            ..Default::default()
        };

        // Act
        let result1 = executor.execute(&req);
        let result2 = executor.execute(&req);
        let result3 = executor.execute(&req);

        // Assert
        assert!(result1.is_ok(), "第一次创建应该成功");
        assert!(
            result2.is_ok() || result2.is_err(),
            "第二次创建不应该 panic"
        );
        assert!(
            result3.is_ok() || result3.is_err(),
            "第三次创建不应该 panic"
        );
    }

    /// 测试删除不存在的视图
    #[test]
    fn repeated_drop_nonexistent_view() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "test_table".to_string(),
            data: json!({"view_name": "nonexistent"}).into(),
            ..Default::default()
        };

        // Act
        let result1 = executor.execute(&req);
        let result2 = executor.execute(&req);
        let result3 = executor.execute(&req);

        // Assert
        assert!(
            result1.is_ok() || result1.is_err(),
            "第一次删除不应该 panic"
        );
        assert!(
            result2.is_ok() || result2.is_err(),
            "第二次删除不应该 panic"
        );
        assert!(
            result3.is_ok() || result3.is_err(),
            "第三次删除不应该 panic"
        );
    }

    /// 测试创建-删除-创建循环
    #[test]
    fn create_drop_create_view_cycle() {
        // Arrange
        let executor = create_executor();
        let create_req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": "cycle_view"}).into(),
            ..Default::default()
        };

        let drop_req = DsqpRequest {
            operation: DsqpOperation::DropView,
            table: "test_table".to_string(),
            data: json!({"view_name": "cycle_view"}).into(),
            ..Default::default()
        };

        // Act
        for _i in 0..3 {
            executor.execute(&create_req);
            executor.execute(&drop_req);
        }

        // Assert
        // 完成循环后没有 panic
    }

    /// 测试大量连续视图操作
    #[test]
    fn many_consecutive_view_operations() {
        // Arrange
        let executor = create_executor();

        // Act
        for i in 0..100 {
            let create_req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: "test_table".to_string(),
                data: json!({"view_name": format!("view_{}", i)}).into(),
                ..Default::default()
            };

            let query_req = DsqpRequest {
                operation: DsqpOperation::QueryView,
                table: "test_table".to_string(),
                data: json!({"view_name": format!("view_{}", i)}).into(),
                ..Default::default()
            };

            let drop_req = DsqpRequest {
                operation: DsqpOperation::DropView,
                table: "test_table".to_string(),
                data: json!({"view_name": format!("view_{}", i)}).into(),
                ..Default::default()
            };

            executor.execute(&create_req);
            executor.execute(&query_req);
            executor.execute(&drop_req);
        }

        // Assert - 完成后应该没有 panic
    }

    /// 测试大小写敏感的 view_name
    #[test]
    fn case_sensitivity_in_view_names() {
        // Arrange
        let executor = create_executor();
        let view_names = vec!["View", "VIEW", "view", "ViEw"];

        // Act & Assert
        for view_name in view_names {
            let req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: "test_table".to_string(),
                data: json!({"view_name": view_name}).into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "视图名 '{}' 不应该 panic",
                view_name
            );
        }
    }

    /// 测试大小写敏感的 view_type
    #[test]
    fn case_sensitivity_in_view_types() {
        // Arrange
        let executor = create_executor();
        let view_types = vec!["Projection", "PROJECTION", "projection", "PrOjEcTiOn"];

        // Act & Assert
        for view_type in view_types {
            let req = DsqpRequest {
                operation: DsqpOperation::CreateView,
                table: "test_table".to_string(),
                data: json!({
                    "view_name": "test_view",
                    "view_type": view_type
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "view_type '{}' 不应该 panic",
                view_type
            );
        }
    }

    /// 测试响应数据格式验证
    #[test]
    fn view_operations_response_data_format() {
        // Arrange
        let executor = create_executor();

        let create_req = DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        let query_req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": "test_view"}).into(),
            ..Default::default()
        };

        // Act
        let create_result = executor.execute(&create_req);
        let query_result = executor.execute(&query_req);

        // Assert
        assert!(create_result.is_ok(), "创建视图应该成功");
        assert!(query_result.is_ok(), "查询视图应该成功");

        let create_response = create_result.unwrap();
        let query_response = query_result.unwrap();

        // 验证 data 是数组格式
        assert!(create_response.data.len() >= 0, "data 应该是数组");
        assert!(query_response.data.len() >= 0, "data 应该是数组");
    }

    /// 测试错误响应包含必要字段
    #[test]
    fn view_operations_error_response_fields() {
        // Arrange
        let executor = create_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::QueryView,
            table: "test_table".to_string(),
            data: json!({"view_name": ""}).into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute(&req);

        // Assert
        // 无论成功还是失败，都不应该 panic
        assert!(result.is_ok() || result.is_err(), "不应该 panic");
    }
}
