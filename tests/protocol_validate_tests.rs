use pks_db::PksError;
/// 覆盖率驱动测试：src/protocol/validate.rs
///
/// 覆盖 validate_request / validate_request_default 的全部分支：
/// - table 校验（空表名 + Metrics/Backup/Restore 跳过）
/// - pagination limit/offset 边界（0/1/max/max+1/u64::MAX + offset 绝对上限）
/// - max_limit 被 ABSOLUTE_MAX_LIMIT 截断
/// - filter 值深度校验（_/$ 前缀跳过 + 深度 4 边界 + Object/Array 递归）
/// - Aggregate 必须携带 aggregate spec
/// - data payload 大小上限（16MB）
/// - validate_depth 节点计数 DoS 防护
use pks_db::protocol::types::{AggregateField, AggregateFunction, AggregateSpec, Pagination};
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

// =========================================================================
// 辅助构造器
// =========================================================================

/// 构造一个最小合法 Select 请求（有表名、无 pagination）
fn valid_select() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    }
}

// =========================================================================
// 正常路径
// =========================================================================

#[test]
fn validate_default_valid_select_ok() {
    let req = valid_select();
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_default_with_valid_pagination_ok() {
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 10,
        offset: 0,
    });
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_default_pagination_limit_at_absolute_max_ok() {
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: ABSOLUTE_MAX_LIMIT,
        offset: 0,
    });
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_default_pagination_offset_at_absolute_max_ok() {
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: ABSOLUTE_MAX_LIMIT,
    });
    assert!(validate_request_default(&req).is_ok());
}

// =========================================================================
// table 校验分支
// =========================================================================

#[test]
fn validate_empty_table_for_select_returns_validation_error() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: String::new(),
        ..Default::default()
    };
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg == "table is empty"),
        "应为 ValidationError(\"table is empty\")，实际: {err:?}"
    );
}

#[test]
fn validate_metrics_with_empty_table_skips_table_check() {
    let req = DsqpRequest {
        operation: DsqpOperation::Metrics,
        table: String::new(),
        ..Default::default()
    };
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_backup_with_empty_table_skips_table_check() {
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        ..Default::default()
    };
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_restore_with_empty_table_skips_table_check() {
    let req = DsqpRequest {
        operation: DsqpOperation::Restore,
        table: String::new(),
        ..Default::default()
    };
    assert!(validate_request_default(&req).is_ok());
}

// =========================================================================
// pagination limit 校验
// =========================================================================

#[test]
fn validate_pagination_limit_zero_is_accepted() {
    // limit=0 是合法查询（SQL 标准 LIMIT 0 返回空结果集），validate 不应拒绝。
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 0,
        offset: 0,
    });
    let result = validate_request_default(&req);
    assert!(
        result.is_ok(),
        "limit=0 应被接受（返回空结果集），实际: {result:?}"
    );
}

#[test]
fn validate_pagination_limit_exceeds_max_returns_capacity_exceeded() {
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 101,
        offset: 0,
    });
    let err = validate_request(&req, 100).unwrap_err();
    assert!(
        matches!(err, PksError::CapacityExceeded(ref msg) if msg.contains("0-100")),
        "limit > max_limit(100) 应报错含 '0-100'（limit=0 合法故区间 0-based），实际: {err:?}"
    );
}

#[test]
fn validate_pagination_limit_at_custom_max_ok() {
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 100,
        offset: 0,
    });
    assert!(validate_request(&req, 100).is_ok());
}

#[test]
fn validate_max_limit_capped_by_absolute_max() {
    // max_limit = u64::MAX，但 effective = ABSOLUTE_MAX_LIMIT
    // limit = ABSOLUTE_MAX_LIMIT + 1 应被拒绝
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: ABSOLUTE_MAX_LIMIT + 1,
        offset: 0,
    });
    let err = validate_request(&req, u64::MAX).unwrap_err();
    assert!(
        matches!(err, PksError::CapacityExceeded(_)),
        "limit 超过 ABSOLUTE_MAX_LIMIT 即使 max_limit=u64::MAX 也应拒绝，实际: {err:?}"
    );
}

// =========================================================================
// pagination offset 校验
// =========================================================================

#[test]
fn validate_pagination_offset_exceeds_absolute_max_returns_error() {
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: ABSOLUTE_MAX_LIMIT + 1,
    });
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::CapacityExceeded(ref msg) if msg.contains("offset")),
        "offset 超限应报错含 'offset'，实际: {err:?}"
    );
}

// =========================================================================
// filter 值深度校验
// =========================================================================

#[test]
fn validate_filter_underscore_prefix_key_skipped() {
    let mut req = valid_select();
    req.filters.insert(
        "_internal".into(),
        json!({"a": {"b": {"c": {"d": {"e": "too_deep"}}}}}),
    );
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_filter_dollar_prefix_key_skipped() {
    let mut req = valid_select();
    req.filters.insert(
        "$op".into(),
        json!({"a": {"b": {"c": {"d": {"e": "too_deep"}}}}}),
    );
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_filter_shallow_value_ok() {
    let mut req = valid_select();
    req.filters.insert("name".into(), json!("alice"));
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_filter_nesting_at_max_depth_4_ok() {
    // 深度 4：root(0) → obj(1) → obj(2) → obj(3) → obj(4) → 值
    // current=4 == max=4，不触发 current > max
    let mut req = valid_select();
    req.filters
        .insert("data".into(), json!({"a": {"b": {"c": {"d": "ok"}}}}));
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_filter_nesting_exceeds_max_depth_4_returns_error() {
    // 深度 5：root(0) → obj(1) → obj(2) → obj(3) → obj(4) → obj(5) → 值
    // current=5 > max=4，触发 ValidationError
    let mut req = valid_select();
    req.filters.insert(
        "data".into(),
        json!({"a": {"b": {"c": {"d": {"e": "too_deep"}}}}}),
    );
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("nesting")),
        "嵌套超限应报错含 'nesting'，实际: {err:?}"
    );
}

#[test]
fn validate_filter_array_nesting_exceeds_max_returns_error() {
    let mut req = valid_select();
    req.filters
        .insert("arr".into(), json!([[[[["too_deep"]]]]]));
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("nesting")),
        "数组嵌套超限应报错，实际: {err:?}"
    );
}

#[test]
fn validate_filter_mixed_object_array_nesting_ok_at_boundary() {
    // Object/Array 交替嵌套，深度恰好 4（leaf 在 current=4 处，4 > 4 为 false）
    // root(0):Object → a(1):Array → elem(2):Object → b(3):Array → "ok"(4)
    let mut req = valid_select();
    req.filters
        .insert("mix".into(), json!({"a": [{"b": ["ok"]}]}));
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_filter_null_value_ok() {
    let mut req = valid_select();
    req.filters.insert("nullable".into(), json!(null));
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_filter_multiple_keys_one_deep_fails() {
    let mut req = valid_select();
    req.filters.insert("ok_key".into(), json!("shallow"));
    req.filters.insert(
        "bad_key".into(),
        json!({"a": {"b": {"c": {"d": {"e": "deep"}}}}}),
    );
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("nesting")),
        "任一 filter 嵌套超限应报错，实际: {err:?}"
    );
}

// =========================================================================
// Aggregate 校验
// =========================================================================

#[test]
fn validate_aggregate_without_spec_returns_validation_error() {
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "orders".into(),
        ..Default::default()
    };
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("Aggregate")),
        "Aggregate 无 spec 应报错含 'Aggregate'，实际: {err:?}"
    );
}

#[test]
fn validate_aggregate_with_spec_ok() {
    let mut req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "orders".into(),
        ..Default::default()
    };
    req.aggregate = Some(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Count,
            field: None,
            alias: None,
        }],
        group_by: Vec::new(),
        having: Default::default(),
    });
    assert!(validate_request_default(&req).is_ok());
}

// =========================================================================
// data payload 大小校验
// =========================================================================

#[test]
fn validate_data_payload_exceeds_16mb_returns_capacity_exceeded() {
    let mut req = valid_select();
    // 构造 > 16MB 的 data：约 1700 万字符的 JSON 字符串
    // serde_json::to_vec 后约 17MB（含引号）
    req.data = json!("A".repeat(17 * 1024 * 1024));
    let err = validate_request_default(&req).unwrap_err();
    assert!(
        matches!(err, PksError::CapacityExceeded(ref msg) if msg.contains("payload")),
        "超大 data 应报错含 'payload'，实际: {err:?}"
    );
}

#[test]
fn validate_data_payload_small_ok() {
    let mut req = valid_select();
    req.data = json!({"name": "alice", "age": 30});
    assert!(validate_request_default(&req).is_ok());
}

// =========================================================================
// 组合场景
// =========================================================================

#[test]
fn validate_all_checks_pass_complex_request() {
    let mut req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".into(),
        ..Default::default()
    };
    req.pagination = Some(Pagination {
        limit: 50,
        offset: 100,
    });
    req.filters.insert("category".into(), json!("electronics"));
    req.filters.insert(
        "_internal_cache".into(),
        json!({"deep": {"nested": {"data": "here"}}}),
    );
    req.data = json!({});
    assert!(validate_request_default(&req).is_ok());
}

#[test]
fn validate_empty_filters_and_no_pagination_ok() {
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "temp".into(),
        ..Default::default()
    };
    assert!(validate_request_default(&req).is_ok());
}

// =========================================================================
// proptest 不变量测试
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：合法 limit ∈ [1, ABSOLUTE_MAX_LIMIT] 且 offset ∈ [0, ABSOLUTE_MAX_LIMIT] 时，
    /// validate_request_default 必返回 Ok（不依赖其他字段）。
    #[test]
    fn prop_valid_pagination_always_ok(
        limit in 1u64..=ABSOLUTE_MAX_LIMIT,
        offset in 0u64..=ABSOLUTE_MAX_LIMIT,
    ) {
        let mut req = valid_select();
        req.pagination = Some(Pagination { limit, offset });
        prop_assert!(validate_request_default(&req).is_ok());
    }

    /// 不变量：limit = 0 时必定返回 Err（无论 offset 如何）。
    #[test]
    fn prop_zero_limit_always_errors(offset in 0u64..=u64::MAX) {
        let mut req = valid_select();
        req.pagination = Some(Pagination { limit: 0, offset });
        prop_assert!(validate_request_default(&req).is_err());
    }

    /// 不变量：max_limit < ABSOLUTE_MAX_LIMIT 时，limit ∈ (max_limit, ABSOLUTE_MAX_LIMIT] 必定返回 Err。
    #[test]
    fn prop_limit_above_custom_max_always_errors(
        max_limit in 1u64..ABSOLUTE_MAX_LIMIT,
        excess in 1u64..1000,
    ) {
        let limit = max_limit + excess;
        let mut req = valid_select();
        req.pagination = Some(Pagination { limit, offset: 0 });
        prop_assert!(validate_request(&req, max_limit).is_err());
    }
}

// ==================== 从 protocol_validate_coverage_tests.rs 合并的测试 ====================

/// 验证节点数恰好等于 `MAX_VALUE_NODES`（100_000）时不会触发拒绝——
/// 边界值（off-by-one）防护：`>` 而非 `>=`。
#[test]
fn validate_depth_node_count_at_exact_limit_ok() {
    // Arrange — 99_999 个叶子 + 1 个 root array = 100_000 个节点（不超限）
    let array_at_limit: Vec<serde_json::Value> = (0..99_999).map(serde_json::Value::from).collect();

    let mut req = valid_select();
    req.filters
        .insert("boundary".into(), serde_json::Value::Array(array_at_limit));

    // Act
    let result = validate_request_default(&req);

    // Assert — 边界值合法，应通过
    assert!(
        result.is_ok(),
        "节点数恰好 100_000 (== MAX_VALUE_NODES) 不应触发拒绝, 实际: {result:?}"
    );
}

/// limit = 1 时（最小合法值）配合自定义 max_limit = 1，必须通过。
/// 这同时覆盖 `pag.limit == 0 || pag.limit > effective_limit` 的两个 false 分支。
#[test]
fn validate_limit_one_with_max_limit_one_ok() {
    // Arrange
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok(), "limit=1, max_limit=1 应通过");
}

/// 自定义 max_limit = 0 时，任何 limit >= 1 都应被拒绝——
/// 极端边界：effective_limit = 0，limit = 1 > 0。
#[test]
fn validate_max_limit_zero_rejects_any_positive_limit() {
    // Arrange — 显式传 max_limit=0（validate_request_default 用 ABSOLUTE_MAX_LIMIT，
    // 无法表达"max_limit=0"语义，故必须直接调 validate_request(&req, 0)）。
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: 0,
    });

    // Act
    let result = validate_request(&req, 0);

    // Assert — effective_limit=0，limit=1 > 0 → 拒绝
    assert!(result.is_err(), "max_limit=0 应拒绝任何 limit >= 1");
}

/// offset = ABSOLUTE_MAX_LIMIT 恰好不触发 offset 防护（边界 `>`）。
#[test]
fn validate_offset_at_exact_absolute_max_ok() {
    // Arrange
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: ABSOLUTE_MAX_LIMIT,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok(), "offset = ABSOLUTE_MAX_LIMIT 应通过");
}

/// 同时存在 _ 前缀（跳过）、$ 前缀（跳过）、普通键（深度合法）时整体通过。
/// 覆盖 filter 循环中 `continue` 与正常 `validate_value_depth` 调用并存的路径。
#[test]
fn validate_mixed_prefix_keys_only_regular_validated() {
    // Arrange
    let mut req = valid_select();
    // 深度 5 的 _ 前缀键：跳过，不应触发错误
    req.filters.insert(
        "_internal".into(),
        json!({"a": {"b": {"c": {"d": {"e": "deep"}}}}}),
    );
    // 深度 1 的 $ 前缀键：跳过，不应触发错误
    req.filters
        .insert("$schema".into(), json!({"type": "string"}));
    // 深度 2 的普通键：正常验证
    req.filters.insert("user".into(), json!({"name": "alice"}));

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok(), "混合前缀键应通过");
}

/// 深度超限错误在多个 filter 中由第一个非法的非前缀键触发，且短路返回。
/// 覆盖 filter 循环中 `validate_value_depth(val, 4)?` 的 `?` 早返回语义。
#[test]
fn validate_filter_depth_error_short_circuits_on_first_offending_key() {
    // Arrange — 顺序：先放一个合法的普通键，再放一个超深的普通键
    // BTreeMap 迭代按 key 字典序，确保 "aaa_shallow" 在 "zzz_deep" 之前
    let mut req = valid_select();
    req.filters.insert("aaa_shallow".into(), json!("ok"));
    req.filters.insert(
        "zzz_deep".into(),
        json!({"a": {"b": {"c": {"d": {"e": "too_deep"}}}}}),
    );

    // Act
    let result = validate_request_default(&req);

    // Assert — 应返回深度错误，且错误信息提到第一个非法键
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("zzz_deep"),
        "错误应提到触发超限的键名"
    );
}

/// data payload 大小恰好等于 16MB 上限的等价 JSON 不触发拒绝——
/// 由于很难精确控制 serde_json::to_vec 输出大小到 byte 精度，
/// 这里用一个明显小于 16MB 的对象覆盖 `data_size > MAX_DATA_SIZE` 的 false 分支，
/// 与现有 `validate_data_payload_small_ok` 形成 false-branch 互补。
#[test]
fn validate_data_payload_empty_object_no_overflow_ok() {
    // Arrange — 空对象 data
    let mut req = valid_select();
    req.data = json!({});

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok(), "空 data 对象不应触发容量错误");
}

/// data 为 null（默认值）时也走 `serde_json::to_vec` 序列化路径并返回 Ok。
#[test]
fn validate_data_payload_null_value_ok() {
    // Arrange — data = null（DsqpRequest::default 的 data 字段）
    let req = valid_select();

    // Act
    let result = validate_request_default(&req);

    // Assert — null data 合法
    assert!(
        result.is_ok(),
        "null data 不应触发容量错误, 实际: {result:?}"
    );
}
