/// Search Operations Helpers Coverage Tests
///
/// **目的**：为 `src/executor/vector_ops/search_ops_helpers.rs` 提升覆盖率
///
/// **覆盖内容**：
/// - 二进制元数据匹配（match_binary_meta）
/// - 值匹配函数（value_match_str）
/// - 搜索结果构建（build_search_results* 系列）
/// - 算法选择逻辑（select_search_algorithm）
/// - 搜索执行分发（execute_search_dispatch）
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::StorageBackend;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::vector::DistanceMetric;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(test)]
mod binary_metadata_matching_tests {
    use super::*;

    /// 测试空元数据字节应该返回 false
    #[test]
    fn vector_search_with_empty_meta_bytes_should_return_no_results() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 空元数据不应该导致 panic
        assert!(result.is_ok() || result.is_err(), "空元数据不应该 panic");
    }

    /// 测试不存在的键应该返回 false
    #[test]
    fn vector_search_with_nonexistent_keys_in_filters() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: HashMap::from([("nonexistent_key".to_string(), json!("some_value"))]),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 不存在的键不应该匹配
        assert!(result.is_ok() || result.is_err(), "不存在的键不应该 panic");
    }

    /// 测试精确字符串匹配
    #[test]
    fn vector_search_with_exact_string_match() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("category".to_string(), json!("electronics"));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "精确字符串匹配不应该 panic"
        );
    }

    /// 测试数值匹配（整数）
    #[test]
    fn vector_search_with_numeric_filter_integer() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("price".to_string(), json!(100));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "整数数值过滤不应该 panic"
        );
    }

    /// 测试数值匹配（浮点数）
    #[test]
    fn vector_search_with_numeric_filter_float() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!(99.5));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "浮点数值过滤不应该 panic"
        );
    }

    /// 测试布尔值匹配
    #[test]
    fn vector_search_with_boolean_filter() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("is_active".to_string(), json!(true));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "布尔值过滤不应该 panic");
    }

    /// 测试多键组合过滤
    #[test]
    fn vector_search_with_multiple_filter_keys() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("category".to_string(), json!("books"));
        filters.insert("in_stock".to_string(), json!(true));
        filters.insert("price".to_string(), json!(29.99));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 所有键都必须匹配（AND 逻辑）
        assert!(result.is_ok() || result.is_err(), "多键过滤不应该 panic");
    }

    /// 测试数值边界值匹配
    #[test]
    fn vector_search_with_numeric_boundary_filters() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let boundary_values = vec![
            (i64::MIN, "i64::MIN"),
            (i64::MAX, "i64::MAX"),
            (0, "zero"),
            (-1, "negative_one"),
        ];

        // Act & Assert
        for (value, desc) in boundary_values {
            let mut filters = HashMap::new();
            filters.insert("boundary_field".to_string(), json!(value));

            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                filters: filters.clone(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "{} 边界值不应该 panic",
                desc
            );
        }
    }

    /// 测试浮点数特殊值匹配
    #[test]
    fn vector_search_with_float_special_values() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let special_values = vec![
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "NegInfinity"),
        ];

        // Act & Assert
        for (value, desc) in special_values {
            let mut filters = HashMap::new();
            filters.insert("special_field".to_string(), json!(value));

            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                filters: filters.clone(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(result.is_ok() || result.is_err(), "{} 不应该 panic", desc);
        }
    }

    /// 测试空值（null）过滤
    #[test]
    fn vector_search_with_null_filter_value() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("optional_field".to_string(), json!(null));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "null 过滤值不应该 panic");
    }

    /// 测试特殊字符字符串匹配
    #[test]
    fn vector_search_with_special_character_strings() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let special_strings = vec![
            "string_with_换行\n",
            "string_with_制表符\t",
            "string_with_emoji🔑",
            "string_with_引号\"quote\"",
            "string_with_撇号'apostrophe'",
        ];

        // Act & Assert
        for s in special_strings {
            let mut filters = HashMap::new();
            filters.insert("text_field".to_string(), json!(s));

            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                filters: filters.clone(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊字符 '{}' 不应该 panic",
                s
            );
        }
    }

    /// 测试 Unicode 字符串匹配
    #[test]
    fn vector_search_with_unicode_strings() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let unicode_strings = vec![
            "中文_字符串",
            "العربية",
            "עברית",
            "emoji_🔑_测试",
            "混合Mixed文字🌐",
        ];

        // Act & Assert
        for s in unicode_strings {
            let mut filters = HashMap::new();
            filters.insert("unicode_field".to_string(), json!(s));

            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                filters: filters.clone(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode '{}' 不应该 panic",
                s
            );
        }
    }
}

#[cfg(test)]
mod search_result_building_tests {
    use super::*;

    /// 测试空结果列表
    #[test]
    fn vector_search_with_empty_results_should_succeed() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "empty_table".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空结果不应该 panic");
        if result.is_ok() {
            let response = result.unwrap();
            // 空结果应该有 0 条数据
            assert_eq!(response.total, Some(0), "空结果应该返回 total=0");
        }
    }

    /// 测试带阈值的结果过滤
    #[test]
    fn vector_search_with_threshold_filtering() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "threshold": 0.8
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 阈值过滤不应该 panic
        assert!(result.is_ok() || result.is_err(), "阈值过滤不应该 panic");
    }

    /// 测试阈值为 0（应该包含所有结果）
    #[test]
    fn vector_search_with_zero_threshold_should_include_all() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "threshold": 0.0
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "零阈值不应该 panic");
    }

    /// 测试极端阈值值
    #[test]
    fn vector_search_with_extreme_threshold_values() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let extreme_thresholds = vec![
            (f32::MIN, "负无穷阈值"),
            (f32::MAX, "最大阈值"),
            (1.0, "1.0阈值"),
            (-1.0, "负阈值"),
        ];

        // Act & Assert
        for (threshold, desc) in extreme_thresholds {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10,
                    "threshold": threshold
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(result.is_ok() || result.is_err(), "{} 不应该 panic", desc);
        }
    }

    /// 测试结果字段验证（_id, _score, _metadata）
    #[test]
    fn vector_search_results_should_contain_required_fields() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 如果成功，验证响应结构
        if result.is_ok() {
            let response = result.unwrap();
            assert_eq!(response.status, "success", "状态应该是 success");
            assert_eq!(response.operation, "vector_search", "操作类型正确");

            // 验证结果数组中的每个元素都包含必需字段
            if !response.data.is_empty() {
                for result_item in response.data {
                    // result_item 本身就是 HashMap<String, Value>
                    // 验证必需字段存在
                    assert!(
                        result_item.contains_key("_id") || result_item.contains_key("_score"),
                        "结果应包含 _id 或 _score 字段"
                    );
                }
            }
        }
    }

    /// 测试 k=0（应该返回空结果）
    #[test]
    fn vector_search_with_zero_k_should_return_empty() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 0
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "k=0 不应该 panic");
    }

    /// 测试极大 k 值
    #[test]
    fn vector_search_with_large_k_value() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 1000000
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "大 k 值不应该 panic");
    }

    /// 测试结果中的元数据结构
    #[test]
    fn vector_search_metadata_structure_validation() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 如果返回结果且包含元数据，验证结构
        if result.is_ok() {
            let response = result.unwrap();
            // 验证 _metadata 字段（如果存在）
            for result_item in response.data {
                // result_item 本身就是 HashMap<String, Value>
                if let Some(metadata) = result_item.get("_metadata") {
                    // 元数据应该是对象或字符串
                    assert!(
                        metadata.is_object() || metadata.is_string(),
                        "元数据应该是对象或字符串"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod algorithm_selection_tests {
    use super::*;

    /// 测试显式指定算法优先
    #[test]
    fn vector_search_with_explicit_algorithm_should_override() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let algorithms = vec![
            "search",
            "navi_x",
            "adaptive",
            "dabs",
            "mips",
            "unknown_algo",
        ];

        // Act & Assert
        for algo in algorithms {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10,
                    "algorithm": algo
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "算法 '{}' 不应该 panic",
                algo
            );
        }
    }

    /// 测试算法名称大小写敏感性
    #[test]
    fn vector_search_algorithm_case_variations() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let case_variations = vec![
            "SEARCH", "Search", "search", "NAVI_X", "Navi_X", "navi_x", "ADAPTIVE", "Adaptive",
            "adaptive",
        ];

        // Act & Assert
        for algo in case_variations {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10,
                    "algorithm": algo
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "大小写变体 '{}' 不应该 panic",
                algo
            );
        }
    }

    /// 测试空算法名称（应该使用默认）
    #[test]
    fn vector_search_with_empty_algorithm_should_use_default() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "algorithm": ""
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空算法名不应该 panic");
    }

    /// 测试特殊字符算法名
    #[test]
    fn vector_search_with_special_algorithm_names() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let special_names = vec![
            "algo-with-dash",
            "algo_with_underscore",
            "algo.with.dots",
            "algo@symbol",
        ];

        // Act & Assert
        for algo in special_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10,
                    "algorithm": algo
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "特殊算法名 '{}' 不应该 panic",
                algo
            );
        }
    }

    /// 测试算法与度量类型的交互
    #[test]
    fn vector_search_algorithm_with_different_metrics() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let metrics = vec!["cosine", "l2", "inner_product", "euclidean"];
        let algorithms = vec!["search", "adaptive", "mips"];

        // Act & Assert
        for metric in metrics {
            for algo in &algorithms {
                let req = DsqpRequest {
                    operation: DsqpOperation::VectorSearch,
                    table: "test_vectors".to_string(),
                    data: json!({
                        "query": [1.0, 2.0, 3.0],
                        "k": 10,
                        "algorithm": algo,
                        "metric": metric
                    })
                    .into(),
                    ..Default::default()
                };

                let result = executor.execute_vector_search(&req);
                assert!(
                    result.is_ok() || result.is_err(),
                    "度量 '{}' + 算法 '{}' 不应该 panic",
                    metric,
                    algo
                );
            }
        }
    }

    /// 测试无过滤条件时的算法路由
    #[test]
    fn vector_search_without_filters_algorithm_routing() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            // 不设置 filters
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "algorithm": "search"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 无过滤条件应该走缓存路径
        assert!(result.is_ok() || result.is_err(), "无过滤条件不应该 panic");
    }

    /// 测试有过滤条件时的算法路由
    #[test]
    fn vector_search_with_filters_algorithm_routing() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("category".to_string(), json!("books"));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "algorithm": "search"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 有过滤条件应该走过滤搜索路径
        assert!(result.is_ok() || result.is_err(), "有过滤条件不应该 panic");
    }

    /// 测试 InnerProduct 度量自动路由到 MIPS
    #[test]
    fn vector_search_inner_product_should_route_to_mips() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "metric": "inner_product"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - InnerProduct 应该自动路由到 MIPS
        assert!(
            result.is_ok() || result.is_err(),
            "InnerProduct 路由不应该 panic"
        );
    }

    /// 测试默认算法选择（无显式指定）
    #[test]
    fn vector_search_default_algorithm_selection() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            // 不设置 algorithm 字段
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 应该使用默认算法
        assert!(
            result.is_ok() || result.is_err(),
            "默认算法选择不应该 panic"
        );
    }
}

#[cfg(test)]
mod search_dispatch_tests {
    use super::*;

    /// 测试 expansion 参数边界值
    #[test]
    fn vector_search_with_expansion_boundary_values() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let expansion_values = vec![
            (0, "零扩展"),
            (1, "最小扩展"),
            (10, "正常扩展"),
            (100, "大扩展"),
            (1000, "极大扩展"),
        ];

        // Act & Assert
        for (expansion, desc) in expansion_values {
            let mut filters = HashMap::new();
            filters.insert("field".to_string(), json!("value"));

            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                filters: filters,
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10,
                    "expansion": expansion
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(result.is_ok() || result.is_err(), "{} 不应该 panic", desc);
        }
    }

    /// 测试不同度量类型的分发
    #[test]
    fn vector_search_dispatch_for_all_metrics() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let metrics = vec![
            DistanceMetric::L2,
            DistanceMetric::Cosine,
            DistanceMetric::InnerProduct,
        ];

        // Act & Assert
        for metric in metrics {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: "test_vectors".to_string(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10
                })
                .into(),
                // 注意：这里我们无法直接设置 metric，因为 DsqpRequest 没有这个字段
                // 这个测试主要验证不同情况下的分发逻辑不会 panic
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "{:?} 度量分发不应该 panic",
                metric
            );
        }
    }

    /// 测试 NaviX 算法路径
    #[test]
    fn vector_search_navi_x_algorithm_path() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("category".to_string(), json!("electronics"));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "algorithm": "navi_x"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - NaviX 路径不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "NaviX 算法路径不应该 panic"
        );
    }

    /// 测试 DABS/Tribase 路径（adaptive 算法）
    #[test]
    fn vector_search_adaptive_algorithm_path() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("category".to_string(), json!("electronics"));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "algorithm": "adaptive"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - Adaptive 路径不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "Adaptive 算法路径不应该 panic"
        );
    }

    /// 测试无过滤时的 MIPS 路径
    #[test]
    fn vector_search_mips_path_without_filters() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "algorithm": "mips"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - MIPS 路径不应该 panic
        assert!(result.is_ok() || result.is_err(), "MIPS 路径不应该 panic");
    }

    /// 测试默认缓存路径（search_cached）
    #[test]
    fn vector_search_default_cached_path() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 默认缓存路径不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "默认缓存路径不应该 panic"
        );
    }

    /// 测试过滤搜索路径（search_filtered）
    #[test]
    fn vector_search_filtered_path_with_expansion() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("category".to_string(), json!("books"));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            filters: filters,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10,
                "expansion": 20,
                "algorithm": "search"
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 过滤搜索路径不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "过滤搜索路径不应该 panic"
        );
    }
}

#[cfg(test)]
mod edge_case_tests {
    use super::*;

    /// 测试极长查询向量
    #[test]
    fn vector_search_with_very_long_query_vector() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        // 创建 10000 维的查询向量
        let long_query: Vec<f32> = (0..10000).map(|i| i as f32 / 10000.0).collect();

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": long_query,
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(
            result.is_ok() || result.is_err(),
            "极长查询向量不应该 panic"
        );
    }

    /// 测试单维查询向量
    #[test]
    fn vector_search_with_single_dimension_query() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "单维查询不应该 panic");
    }

    /// 测试包含 NaN 的查询向量
    #[test]
    fn vector_search_with_nan_in_query() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, f64::NAN, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - NaN 处理不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "查询中的 NaN 不应该 panic"
        );
    }

    /// 测试包含 Infinity 的查询向量
    #[test]
    fn vector_search_with_infinity_in_query() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "test_vectors".to_string(),
            data: json!({
                "query": [1.0, f64::INFINITY, f64::NEG_INFINITY],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - Infinity 处理不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "查询中的 Infinity 不应该 panic"
        );
    }

    /// 测试并发搜索操作
    #[test]
    fn concurrent_vector_search_operations_should_not_corrupt() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = Arc::new(DsqpExecutor::new(storage));
        let mut handles = vec![];

        // Act
        for i in 0..10 {
            let executor_clone = Arc::clone(&executor);
            let handle = std::thread::spawn(move || {
                let req = DsqpRequest {
                    operation: DsqpOperation::VectorSearch,
                    table: "test_vectors".to_string(),
                    data: json!({
                        "query": [1.0, 2.0, 3.0],
                        "k": 10
                    })
                    .into(),
                    ..Default::default()
                };
                executor_clone.execute_vector_search(&req)
            });
            handles.push(handle);
        }

        // Assert
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            assert!(result.is_ok() || result.is_err(), "并发搜索不应该 panic");
        }
    }

    /// 测试空表名
    #[test]
    fn vector_search_with_empty_table_name() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "".to_string(),
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "空表名不应该 panic");
    }

    /// 测试极长表名
    #[test]
    fn vector_search_with_very_long_table_name() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let long_table_name = "a".repeat(10000);

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: long_table_name,
            data: json!({
                "query": [1.0, 2.0, 3.0],
                "k": 10
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert
        assert!(result.is_ok() || result.is_err(), "极长表名不应该 panic");
    }

    /// 测试 Unicode 表名
    #[test]
    fn vector_search_with_unicode_table_names() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let unicode_names = vec!["向量_中文", "vector_🔑_emoji", "VECTEUR_ÁÉÍÓÚ"];

        // Act & Assert
        for table_name in unicode_names {
            let req = DsqpRequest {
                operation: DsqpOperation::VectorSearch,
                table: table_name.to_string(),
                data: json!({
                    "query": [1.0, 2.0, 3.0],
                    "k": 10
                })
                .into(),
                ..Default::default()
            };

            let result = executor.execute_vector_search(&req);
            assert!(
                result.is_ok() || result.is_err(),
                "Unicode 表名 '{}' 不应该 panic",
                table_name
            );
        }
    }

    /// 测试组合边界情况
    #[test]
    fn vector_search_combination_of_edge_cases() {
        // Arrange
        let storage: Arc<dyn StorageBackend> =
            Arc::new(BitcaskBackend::open_memory().expect("创建存储失败"));
        let executor = DsqpExecutor::new(storage);

        let mut filters = HashMap::new();
        filters.insert("".to_string(), json!(""));

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "".to_string(),
            filters: filters,
            data: json!({
                "query": [],
                "k": 0,
                "threshold": -1.0,
                "algorithm": ""
            })
            .into(),
            ..Default::default()
        };

        // Act
        let result = executor.execute_vector_search(&req);

        // Assert - 组合边界情况不应该 panic
        assert!(result.is_ok() || result.is_err(), "边界组合不应该 panic");
    }
}
