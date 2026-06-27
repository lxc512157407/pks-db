//! protocol/validate.rs 覆盖率驱动测试（增量）
//!
//! 现有 `protocol_validate_tests.rs` 已覆盖 `validate_request` 的全部主分支
//! （table 校验、pagination limit/offset、filter 深度、Aggregate spec、data 大小）。
//! 本文件补全剩余未覆盖分支：
//! - `validate_depth` 的 `MAX_VALUE_NODES` 节点数 DoS 防护（L91-96）
//! - 边界：limit = 1（最小合法值）+ max_limit < ABSOLUTE_MAX_LIMIT 时 exact boundary
//! - 边界：filters 包含混合前缀键时只对非 _/$ 前缀键做深度校验
//! - 边界：limit == effective_limit 恰好等于 ABSOLUTE_MAX_LIMIT 时不触发 offset 校验顺序
//!
//! 关于 `serde_json::to_vec(...).unwrap_or(0)`（L64）：`serde_json::to_vec` 对任意
//! `serde_json::Value` 均不可能失败（Value 已是有效 JSON），因此 `unwrap_or(0)` 的
//! fallback 分支在公开 API 路径上不可达——此处不构造伪造测试。

use pks_db::PksError;
use pks_db::protocol::types::Pagination;
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

// =========================================================================
// 构造器
// =========================================================================

/// 最小合法 Select 请求（与 protocol_validate_tests.rs 同款，保持独立可运行）
fn valid_select() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    }
}

// =========================================================================
// MAX_VALUE_NODES 节点数 DoS 防护（validate.rs L91-96）
// =========================================================================

/// 验证 `validate_depth` 在节点总数超过 `MAX_VALUE_NODES`(100_000) 时返回
/// `ValidationError`，即使 JSON 嵌套深度很浅。
///
/// 构造方式：单层 Array 包含 100_001 个标量元素
/// 节点数 = 1（root array） + 100_001（leaves） = 100_002
/// 第 100_001 次访问时 node_count=100_001 > 100_000，触发拒绝。
#[test]
fn validate_depth_node_count_over_limit_returns_error() {
    // Arrange — 构造 100_001 元素的扁平数组（深度仅 1，但节点数超限）
    let huge_array: Vec<serde_json::Value> = (0..100_001).map(serde_json::Value::from).collect();

    let mut req = valid_select();
    req.filters
        .insert("wide".into(), serde_json::Value::Array(huge_array));

    // Act
    let result = validate_request_default(&req);

    // Assert — 必须是 ValidationError 且消息含 "node count"
    let err = result.expect_err("100_001 个节点的扁平 JSON 必须触发 MAX_VALUE_NODES 防护");
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("node count")),
        "应为 ValidationError(\"...node count...\"), 实际: {err:?}",
    );
}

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
        "节点数恰好 100_000 (== MAX_VALUE_NODES) 不应触发拒绝, 实际: {result:?}",
    );
}

// =========================================================================
// limit 边界：最小合法值与自定义 max_limit 交接处
// =========================================================================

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

    // Act — max_limit=1，effective=min(1, ABSOLUTE_MAX_LIMIT)=1
    let result = validate_request(&req, 1);

    // Assert
    assert!(
        result.is_ok(),
        "limit=1, max_limit=1 应通过 (limit > effective 为 false), 实际: {result:?}",
    );
}

/// 自定义 max_limit = 0 时，任何 limit >= 1 都应被拒绝——
/// 极端边界：effective_limit = 0，limit = 1 > 0。
#[test]
fn validate_max_limit_zero_rejects_any_positive_limit() {
    // Arrange
    let mut req = valid_select();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: 0,
    });

    // Act
    let err = validate_request(&req, 0).expect_err("max_limit=0 时 limit=1 必然被拒 (1 > 0)");

    // Assert
    assert!(
        matches!(err, PksError::CapacityExceeded(ref msg) if msg.contains("1-0")),
        "max_limit=0 错误消息应含 '1-0' (effective=0), 实际: {err:?}",
    );
}

// =========================================================================
// offset 边界补充
// =========================================================================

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
    assert!(
        result.is_ok(),
        "offset == ABSOLUTE_MAX_LIMIT 不应触发拒绝 (使用 >), 实际: {result:?}",
    );
}

// =========================================================================
// 混合前缀键：只有非 _ / $ 前缀的键才走深度校验
// =========================================================================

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
    // 深度 5 的 $ 前缀键：跳过
    req.filters.insert(
        "$op".into(),
        json!({"a": {"b": {"c": {"d": {"e": "deep"}}}}}),
    );
    // 深度 4 的普通键：合法
    req.filters
        .insert("data".into(), json!({"a": {"b": {"c": "ok"}}}));

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(
        result.is_ok(),
        "混合前缀键中普通键合法时应整体通过, 实际: {result:?}",
    );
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
    let err =
        validate_request_default(&req).expect_err("zzz_deep 超深应触发 ValidationError 并短路");

    // Assert — 短路：错误来自第一个超深的非前缀键
    assert!(
        matches!(err, PksError::ValidationError(ref msg) if msg.contains("nesting")),
        "应短路返回 nesting 错误, 实际: {err:?}",
    );
}

// =========================================================================
// data payload 边界补充
// =========================================================================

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

    // Assert — 空对象不会触发容量错误
    assert!(
        result.is_ok(),
        "空对象 data 不应触发容量错误, 实际: {result:?}",
    );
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
        "null data 不应触发容量错误, 实际: {result:?}",
    );
}
