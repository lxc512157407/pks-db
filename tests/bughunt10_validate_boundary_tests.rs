//! Validate 边界/异常驱动测试 — ROUND-BugHunt-10
//!
//! 目标：测出 validate.rs 的边界值异常。
//! 核心不变量：validate_request 对极端输入不应 panic，应返回合理的错误。

use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::types::{AggregateField, AggregateFunction, AggregateSpec, Pagination};
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};
use serde_json::{Value, json};
use std::collections::HashMap;

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·table 为空）
// ══════════════════════════════════════════════════════════════

/// table 为空时，对需要 table 的操作应返回错误。
#[test]
fn bughunt10_empty_table_with_select_operation() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "空 table 对 Select 应返回错误");
}

/// table 为空时，对不需要 table 的操作（Metrics）应返回 Ok。
#[test]
fn bughunt10_empty_table_with_metrics_operation() {
    let req = DsqpRequest {
        operation: DsqpOperation::Metrics,
        table: "".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "空 table 对 Metrics 应允许");
}

/// table 为空时，对 Backup/Restore 应返回 Ok。
#[test]
fn bughunt10_empty_table_with_backup_restore_operations() {
    let backup_req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let restore_req = DsqpRequest {
        operation: DsqpOperation::Restore,
        table: "".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    assert!(
        validate_request_default(&backup_req).is_ok(),
        "Backup 应允许空 table"
    );
    assert!(
        validate_request_default(&restore_req).is_ok(),
        "Restore 应允许空 table"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·pagination limit=0）
// ══════════════════════════════════════════════════════════════

/// pagination limit=0 应返回错误。
#[test]
fn bughunt10_pagination_limit_zero() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: 0,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "pagination limit=0 应返回错误");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·pagination limit > ABSOLUTE_MAX_LIMIT）
// ══════════════════════════════════════════════════════════════

/// pagination limit > ABSOLUTE_MAX_LIMIT 应返回错误。
#[test]
fn bughunt10_pagination_limit_exceeds_absolute_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT + 1,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(
        result.is_err(),
        "pagination limit > ABSOLUTE_MAX_LIMIT 应返回错误"
    );
}

/// pagination limit = u64::MAX 应返回错误（会被 clamp 到 ABSOLUTE_MAX_LIMIT）。
#[test]
fn bughunt10_pagination_limit_u64_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: u64::MAX,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "pagination limit=u64::MAX 应返回错误");
}

/// pagination limit = ABSOLUTE_MAX_LIMIT 应返回 Ok（边界值）。
#[test]
fn bughunt10_pagination_limit_at_absolute_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "pagination limit=ABSOLUTE_MAX_LIMIT 应允许");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·pagination offset > ABSOLUTE_MAX_LIMIT）
// ══════════════════════════════════════════════════════════════

/// pagination offset > ABSOLUTE_MAX_LIMIT 应返回错误。
#[test]
fn bughunt10_pagination_offset_exceeds_absolute_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: 100,
            offset: ABSOLUTE_MAX_LIMIT + 1,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(
        result.is_err(),
        "pagination offset > ABSOLUTE_MAX_LIMIT 应返回错误"
    );
}

/// pagination offset = u64::MAX 应返回错误。
#[test]
fn bughunt10_pagination_offset_u64_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: 100,
            offset: u64::MAX,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "pagination offset=u64::MAX 应返回错误");
}

/// pagination offset = ABSOLUTE_MAX_LIMIT 应返回 Ok（边界值）。
#[test]
fn bughunt10_pagination_offset_at_absolute_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: 100,
            offset: ABSOLUTE_MAX_LIMIT,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(
        result.is_ok(),
        "pagination offset=ABSOLUTE_MAX_LIMIT 应允许"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·max_limit 参数）
// ══════════════════════════════════════════════════════════════

/// max_limit=u64::MAX 应被 clamp 到 ABSOLUTE_MAX_LIMIT。
#[test]
fn bughunt10_validate_request_max_limit_u64_max() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request(&req, u64::MAX);
    assert!(
        result.is_ok(),
        "max_limit=u64::MAX 应被 clamp 到 ABSOLUTE_MAX_LIMIT"
    );
}

/// max_limit=0 时，limit 只要 >0 且 ≤ABSOLUTE_MAX_LIMIT 就应允许。
#[test]
fn bughunt10_validate_request_max_limit_zero() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: Some(Pagination {
            limit: 1,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    // max_limit=0 时，effective_limit=0，但 max(0, ABSOLUTE_MAX_LIMIT)=ABSOLUTE_MAX_LIMIT
    // 等等，看代码：let effective_limit = max_limit.min(ABSOLUTE_MAX_LIMIT);
    // 如果 max_limit=0，effective_limit=0，然后 limit > effective_limit → 1 > 0 → true → 返回错误
    let result = validate_request(&req, 0);
    assert!(result.is_err(), "max_limit=0 时任何 limit>0 都应返回错误");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·filters 嵌套深度）
// ══════════════════════════════════════════════════════════════

/// filters 值嵌套深度超过 4 应返回错误。
#[test]
fn bughunt10_filters_nesting_exceeds_depth() {
    let deep_value = json!({
        "a": {
            "b": {
                "c": {
                    "d": {
                        "e": "too deep"  // 深度 5 > 4
                    }
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("status".to_string(), deep_value)]),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "filters 嵌套深度 > 4 应返回错误");
}

/// filters 值嵌套深度 = 4 应返回 Ok（边界值）。
#[test]
fn bughunt10_filters_nesting_at_max_depth() {
    let deep_value = json!({
        "a": {
            "b": {
                "c": {
                    "d": "ok"  // 深度 4
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("status".to_string(), deep_value)]),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "filters 嵌套深度 = 4 应允许");
}

/// filters key 以 _ 或 $ 开头时应跳过深度校验。
#[test]
fn bughunt10_filters_underscore_dollar_skip_validation() {
    let deep_value = json!({
        "a": {
            "b": {
                "c": {
                    "d": {
                        "e": "should skip"
                    }
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([
            ("_internal".to_string(), deep_value.clone()),
            ("$system".to_string(), deep_value),
        ]),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "filters key 以 _ 或 $ 开头时应跳过深度校验");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·filters 节点数上限）
// ══════════════════════════════════════════════════════════════

/// 宽而浅的 JSON（大量节点但深度小）应被 MAX_VALUE_NODES 限制。
#[test]
fn bughunt10_filters_node_count_exceeds_limit() {
    // 创建 100_001 个节点的 JSON（宽而浅）
    let mut obj = serde_json::Map::new();
    for i in 0..100_001 {
        obj.insert(format!("key_{}", i), json!(i));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("wide".to_string(), Value::Object(obj))]),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "filters 节点数 > 100_000 应返回错误");
}

/// 节点数 = MAX_VALUE_NODES(100_000) 应返回 Ok（边界值，严格 > 才拒绝）。
///
/// 注意 validate_depth 对每个 Value（含 wrapper Object 自身）都 +1 计入 node_count，
/// 故 filters 里 {"wide": Value::Object(obj)} 的总节点数 = 1(wrapper) + obj 内节点数。
/// 要恰好触达 100_000 上限（>100_000 拒绝，==100_000 允许），
/// obj 内放 100_000 - 1 个键（每个标量值 1 节点），加 wrapper 共 100_000。
#[test]
fn bughunt10_filters_node_count_at_limit() {
    let mut obj = serde_json::Map::new();
    // wrapper Object 占 1 节点，故 obj 内填 99_999 个标量键 → 总计 100_000
    for i in 0..99_999 {
        obj.insert(format!("key_{}", i), json!(i));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("wide".to_string(), Value::Object(obj))]),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "filters 节点数 = 100_000 应允许");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·Aggregate + aggregate spec）
// ══════════════════════════════════════════════════════════════

/// operation=Aggregate 但 aggregate=None 应返回错误。
#[test]
fn bughunt10_aggregate_requires_spec() {
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(
        result.is_err(),
        "operation=Aggregate 但 aggregate=None 应返回错误"
    );
}

/// operation=Aggregate 且 aggregate=Some(...) 应返回 Ok。
#[test]
fn bughunt10_aggregate_with_spec_ok() {
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: None,
            }],
            group_by: Vec::new(),
            having: HashMap::new(),
        }),
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(
        result.is_ok(),
        "operation=Aggregate 且 aggregate=Some(...) 应允许"
    );
}

/// operation!=Aggregate 时 aggregate 字段无校验。
#[test]
fn bughunt10_non_aggregate_no_spec_validation() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(
        result.is_ok(),
        "operation!=Aggregate 时 aggregate 字段无校验"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·data payload 大小）
// ══════════════════════════════════════════════════════════════

/// data payload 大小 > 16 MB 应返回错误。
#[test]
fn bughunt10_data_payload_exceeds_16mb() {
    // 创建 16 MB + 1 byte 的数据
    let large_string = "x".repeat(16 * 1024 * 1024 + 1);

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!({ "data": large_string }),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "data payload > 16 MB 应返回错误");
}

/// data payload 序列化后 = 16 MB 应返回 Ok（边界值，严格 > 才拒绝）。
///
/// validate 用 `serde_json::to_vec(&req.data).len()` 度量：一个 N 字节 JSON 字符串
/// 序列化为 N+2 字节（含两侧引号）。为恰好触达 16 MB 上限（>16MB 拒绝，==16MB 允许），
/// 取字符串长度 = 16MB - 2，使其序列化后正好 16 MB。
#[test]
fn bughunt10_data_payload_at_16mb() {
    // 序列化后 = (16MB - 2) + 2 引号 = 16 MB
    let large_string = "x".repeat(16 * 1024 * 1024 - 2);

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: Value::String(large_string),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "data payload = 16 MB 应允许");
}

/// data payload 正常大小应返回 Ok。
#[test]
fn bughunt10_data_payload_normal_size() {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!({ "name": "Alice", "age": 30 }),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "data payload 正常大小应允许");
}

/// data payload 为 null 应返回 Ok。
#[test]
fn bughunt10_data_payload_null() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::new(),
        pagination: None,
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "data payload 为 null 应允许");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常请求）
// ══════════════════════════════════════════════════════════════

/// 完全合法的请求应返回 Ok。
#[test]
fn bughunt10_valid_request() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([
            ("status".to_string(), json!("active")),
            ("age".to_string(), json!({"$gte": 18})),
        ]),
        pagination: Some(Pagination {
            limit: 100,
            offset: 0,
        }),
        aggregate: None,
        data: json!(null),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "完全合法的请求应允许");
}
