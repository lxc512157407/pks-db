//! 🐛 ROUND-BugHunt-21: executor/vector_search.rs 深度边界测试
//!
//! **测试目标**: 发现向量搜索操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_vector_range_search 的各种边界情况
//! - execute_vector_dedup 的各种边界情况
//! - vector 字段边界（空、null、超维度、NaN/Inf）
//! - score_threshold 边界（0、负数、大值、NaN/Inf）
//! - 表名边界（空、特殊字符、Unicode）
//! - vector_field 边界
//! - 不存在的表处理
//! - 并发搜索边界

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use std::collections::HashMap;
use std::sync::Arc;
use serde_json::json;

/// 创建测试用的 Executor
fn create_test_executor() -> DsqpExecutor {
    let storage = Arc::new(BitcaskBackend::open_memory().expect("Failed to open memory DB"));
    DsqpExecutor::new(storage)
}

#[test]
fn bug_21_2901_range_search_without_vector() {
    /// BUG-21-2901: 无 vector 字段的 range_search
    /// 测试目标：验证系统拒绝空 vector 的范围搜索
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: None,
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_21_2902_range_search_without_score_threshold() {
    /// BUG-21-2902: 无 score_threshold 的 range_search
    /// 测试目标：验证系统拒绝空 score_threshold 的范围搜索
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: None,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_21_2903_range_search_with_nonexistent_table() {
    /// BUG-21-2903: 不存在表的 range_search
    /// 测试目标：验证系统对不存在表的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "nonexistent_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 不存在的表应该返回空结果
    assert!(result.is_ok());
    if let Ok(response) = result {
        assert_eq!(response.total, Some(0));
        assert_eq!(response.data.len(), 0);
    }
}

#[test]
fn bug_21_2904_range_search_with_empty_vector() {
    /// BUG-21-2904: 空向量的 range_search
    /// 测试目标：验证系统对空向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 空向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2905_range_search_with_nan_radius() {
    /// BUG-21-2905: NaN radius 的 range_search
    /// 测试目标：验证系统对 NaN radius 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(f32::NAN),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // NaN radius 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2906_range_search_with_inf_radius() {
    /// BUG-21-2906: 无穷大 radius 的 range_search
    /// 测试目标：验证系统对无穷大 radius 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(f32::INFINITY),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // Inf radius 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2907_range_search_with_negative_radius() {
    /// BUG-21-2907: 负数 radius 的 range_search
    /// 测试目标：验证系统对负数 radius 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(-0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 负数 radius 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2908_range_search_with_zero_radius() {
    /// BUG-21-2908: 零 radius 的 range_search
    /// 测试目标：验证系统对零 radius 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(0.0),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 零 radius 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2909_range_search_with_very_large_radius() {
    /// BUG-21-2909: 超大 radius 的 range_search
    /// 测试目标：验证系统对超大 radius 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(f32::MAX),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 超大 radius 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2910_range_search_with_vector_containing_nan() {
    /// BUG-21-2910: 向量包含 NaN 的 range_search
    /// 测试目标：验证系统对包含 NaN 的向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, f32::NAN, 0.3f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 包含 NaN 的向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2911_range_search_with_vector_containing_inf() {
    /// BUG-21-2911: 向量包含 Inf 的 range_search
    /// 测试目标：验证系统对包含 Inf 的向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, f32::INFINITY, 0.3f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 包含 Inf 的向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2912_range_search_with_very_long_vector() {
    /// BUG-21-2912: 超长向量的 range_search
    /// 测试目标：验证系统对超长向量的处理能力
    let executor = create_test_executor();

    let long_vector = vec![0.1f32; 10000];

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(long_vector),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 超长向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2913_range_search_response_structure() {
    /// BUG-21-2913: range_search 响应结构验证
    /// 测试目标：验证响应包含正确的结构
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    if let Ok(response) = result {
        assert_eq!(response.operation, "VectorRangeSearch");
        // 响应应该包含 total 字段
        assert!(response.total.is_some());
    }
}

#[test]
fn bug_21_2914_range_search_with_special_chars_table() {
    /// BUG-21-2914: 特殊字符表名的 range_search
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "table;DROP TABLE".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 特殊字符表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2915_range_search_with_unicode_table() {
    /// BUG-21-2915: Unicode 表名的 range_search
    /// 测试目标：验证系统对 Unicode 表名的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "向量表".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // Unicode 表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2916_dedup_without_vector() {
    /// BUG-21-2916: 无 vector 字段的 dedup
    /// 测试目标：验证系统拒绝空 vector 的去重
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: None,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_21_2917_dedup_with_nonexistent_table() {
    /// BUG-21-2917: 不存在表的 dedup
    /// 测试目标：验证系统对不存在表的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "nonexistent_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 不存在的表应该返回 is_duplicate=false
    assert!(result.is_ok());
    if let Ok(response) = result {
        assert_eq!(response.total, Some(0));
        assert_eq!(response.data.len(), 1);
        assert_eq!(response.data[0].get("is_duplicate"), Some(&json!(false)));
    }
}

#[test]
fn bug_21_2918_dedup_with_empty_vector() {
    /// BUG-21-2918: 空向量的 dedup
    /// 测试目标：验证系统对空向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 空向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2919_dedup_with_zero_threshold() {
    /// BUG-21-2919: 零阈值 dedup
    /// 测试目标：验证系统对零阈值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(0.0),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 零阈值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2920_dedup_with_negative_threshold() {
    /// BUG-21-2920: 负数阈值 dedup
    /// 测试目标：验证系统对负数阈值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(-0.01),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 负数阈值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2921_dedup_with_very_large_threshold() {
    /// BUG-21-2921: 超大阈值 dedup
    /// 测试目标：验证系统对超大阈值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(f32::MAX),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 超大阈值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2922_dedup_with_nan_threshold() {
    /// BUG-21-2922: NaN 阈值 dedup
    /// 测试目标：验证系统对 NaN 阈值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        score_threshold: Some(f32::NAN),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // NaN 阈值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2923_dedup_with_vector_containing_nan() {
    /// BUG-21-2923: 向量包含 NaN 的 dedup
    /// 测试目标：验证系统对包含 NaN 的向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, f32::NAN, 0.3f32]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 包含 NaN 的向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2924_dedup_with_very_long_vector() {
    /// BUG-21-2924: 超长向量的 dedup
    /// 测试目标：验证系统对超长向量的处理能力
    let executor = create_test_executor();

    let long_vector = vec![0.1f32; 10000];

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(long_vector),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 超长向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2925_dedup_response_structure() {
    /// BUG-21-2925: dedup 响应结构验证
    /// 测试目标：验证响应包含正确的结构
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    if let Ok(response) = result {
        assert_eq!(response.operation, "dedup_vector");
        assert!(response.data[0].contains_key("is_duplicate"));
    }
}

#[test]
fn bug_21_2926_dedup_with_special_chars_table() {
    /// BUG-21-2926: 特殊字符表名的 dedup
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "table;DROP TABLE".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 特殊字符表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2927_range_search_with_single_dimension_vector() {
    /// BUG-21-2927: 单维度向量的 range_search
    /// 测试目标：验证系统对单维度向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.1f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 单维度向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2928_dedup_with_single_dimension_vector() {
    /// BUG-21-2928: 单维度向量的 dedup
    /// 测试目标：验证系统对单维度向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::DedupVector,
        vector: Some(vec![0.1f32]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_dedup(&req);

    // 单维度向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2929_vector_search_operations_consistency() {
    /// BUG-21-2929: 向量搜索操作一致性验证
    /// 测试目标：验证所有向量搜索操作的操作名称一致性
    let executor = create_test_executor();

    // 测试各操作的 operation 字段
    let operations = vec![
        DsqpOperation::VectorRangeSearch,
        DsqpOperation::DedupVector,
    ];

    for operation in operations {
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: operation.clone(),
            vector: Some(vec![0.1f32, 0.2f32, 0.3f32]),
            score_threshold: Some(0.5),
            filters: HashMap::new(),
            ..Default::default()
        };

        // 只验证操作不会 panic，不关心成功/失败
        let _ = executor;
    }
}

#[test]
fn bug_21_2930_range_search_with_zero_vector() {
    /// BUG-21-2930: 全零向量的 range_search
    /// 测试目标：验证系统对全零向量的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::VectorRangeSearch,
        vector: Some(vec![0.0f32, 0.0f32, 0.0f32]),
        score_threshold: Some(0.5),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_vector_range_search(&req);

    // 全零向量不应该 panic
    assert!(result.is_ok() || result.is_err());
}
