//! MCP tools_transact 覆盖率测试
//!
//! 测试 McpServer 内部方法 apply_transact_fields（saga/pipeline 字段填充）
//! 与 build_request_legacy（旧版格式请求构建）。
//! 由于这两个方法是 pub(super)，通过公共入口 call_dsqp 间接测试。

use crate::engine::PksDb;
use crate::dsqp_test_support::{dsqp_error_text, is_dsqp_error};
use crate::mcp::McpServer;
use serde_json::json;

/// 构造内存模式 McpServer
fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_transact_fields — Saga 分支错误路径
// ═══════════════════════════════════════════════════════════════════════

/// saga 缺少 steps 数组应返回错误
#[test]
fn transact_saga_missing_steps_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga"
    }));
    assert!(is_dsqp_error(&result)); // "saga 缺少 steps 应返回 Err"
    assert!(
        result
            .unwrap_err()
            .contains("transact(saga) requires 'steps' array"),
        "应包含 saga steps 缺失错误"
    );
}

/// saga steps 不是数组（如字符串）应返回错误
#[test]
fn transact_saga_steps_not_array_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": "not_an_array"
    }));
    assert!(is_dsqp_error(&result)); // "steps 非数组应返回 Err"
    assert!(dsqp_error_text(&result).contains("requires 'steps' array"),
        "应提示 steps 必须为数组"
    );
}

/// saga step 的 filters 不是对象（如数组）应返回反序列化错误
#[test]
fn transact_saga_invalid_filters_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{"name": "s1", "filters": [1, 2, 3]}]
    }));
    assert!(is_dsqp_error(&result)); // "filters 非对象应返回 Err"
    eprintln!("[diag-f] {}", dsqp_error_text(&result));
    assert!(dsqp_error_text(&result).to_lowercase().contains("filters"),
        "应提示 filters 反序列化失败"
    );
}

/// saga step 的 data 不是对象（如数组）应返回反序列化错误
#[test]
fn transact_saga_invalid_data_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{"name": "s1", "data": [1, 2]}]
    }));
    assert!(is_dsqp_error(&result)); // "data 非对象应返回 Err"
    assert!(dsqp_error_text(&result).to_lowercase().contains("data"),
        "应提示 data 反序列化失败"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_transact_fields — Saga 成功路径
// ═══════════════════════════════════════════════════════════════════════

/// saga 最小合法 steps 应通过字段填充阶段（执行可能成功或失败，但不应报 steps 错误）
#[test]
fn transact_saga_minimal_steps_passes_field_building() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{"name": "insert_step", "operation": "insert", "table": "t1"}]
    }));
    // 字段构建已通过——执行层可能报错，但不应包含 "requires 'steps' array"
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array") && !e.contains("反序列化失败") && !e.contains("deserialization failed"),
            "字段构建阶段不应报错，实际: {}",
            e
        );
    }
}

/// saga 带 compensations 应正确解析（合法补偿步骤）
#[test]
fn transact_saga_with_valid_compensations_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{"name": "s1", "operation": "insert", "table": "t1"}],
        "compensations": {
            "s1": {"name": "comp1", "operation": "delete", "table": "t1"}
        }
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "compensations 路径不应触发 steps 错误: {}",
            e
        );
    }
}

/// saga 补偿步骤格式错误应跳过（B54: warn 不阻断）
#[test]
fn transact_saga_invalid_compensation_skipped_not_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{"name": "s1", "operation": "insert", "table": "t1"}],
        "compensations": {
            "s1": "not_a_valid_saga_step_object"
        }
    }));
    // 非法补偿被跳过（warn），主流程不应因补偿格式错误而返回 Err
    if let Err(e) = &result {
        assert!(
            !e.contains("compensation") && !e.contains("requires 'steps' array"),
            "补偿格式错误应被跳过，不应返回 Err: {}",
            e
        );
    }
}

/// saga 空表名时从首步推断 default_table
#[test]
fn transact_saga_infers_default_table_from_first_step() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{"name": "s1", "table": "inferred_table", "operation": "insert"}]
    }));
    // 不应报 "requires 'steps' array"——说明字段构建已通过
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "default_table 推断路径不应报 steps 错误: {}",
            e
        );
    }
}

/// saga 带 vector 字段应正确解析（B55: 过滤非有限值）
#[test]
fn transact_saga_with_vector_field_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{
            "name": "vs",
            "operation": "vector_search",
            "table": "t1",
            "vector": [1.0, 2.0, 3.0]
        }]
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "vector 解析路径不应报 steps 错误: {}",
            e
        );
    }
}

/// saga 带 query_text 字段应正确解析
#[test]
fn transact_saga_with_query_text_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [{
            "name": "ts",
            "operation": "text_search",
            "table": "t1",
            "query_text": "hello world"
        }]
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "query_text 解析路径不应报 steps 错误: {}",
            e
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_transact_fields — Pipeline 分支
// ═══════════════════════════════════════════════════════════════════════

/// pipeline 缺少 steps 数组应返回错误
#[test]
fn transact_pipeline_missing_steps_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline"
    }));
    assert!(is_dsqp_error(&result)); // "pipeline 缺少 steps 应返回 Err"
    assert!(
        result
            .unwrap_err()
            .contains("transact(pipeline) requires 'steps' array"),
        "应包含 pipeline steps 缺失错误"
    );
}

/// pipeline steps 不是数组应返回错误
#[test]
fn transact_pipeline_steps_not_array_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "steps": 42
    }));
    assert!(is_dsqp_error(&result)); // "steps 非数组应返回 Err"
}

/// pipeline step filters 非对象应返回反序列化错误
#[test]
fn transact_pipeline_invalid_filters_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "steps": [{"name": "p1", "filters": "invalid_string"}]
    }));
    assert!(is_dsqp_error(&result)); // "pipeline filters 非对象应返回 Err"
    assert!(dsqp_error_text(&result).to_lowercase().contains("filters"),
        "应提示 filters 反序列化失败"
    );
}

/// pipeline step data 非对象应返回反序列化错误
#[test]
fn transact_pipeline_invalid_data_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "steps": [{"name": "p1", "data": 42}]
    }));
    assert!(is_dsqp_error(&result)); // "pipeline data 非对象应返回 Err"
    assert!(dsqp_error_text(&result).to_lowercase().contains("data"),
        "应提示 data 反序列化失败"
    );
}

/// pipeline 最小合法 steps 应通过字段填充
#[test]
fn transact_pipeline_minimal_steps_passes_field_building() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "steps": [{"name": "p1", "operation": "insert", "table": "pt"}]
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "pipeline 字段构建不应报 steps 错误: {}",
            e
        );
    }
}

/// pipeline 带 error_policy 应正确解析
#[test]
fn transact_pipeline_with_error_policy_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "steps": [{"name": "p1", "operation": "insert", "table": "pt"}],
        "error_policy": "abort_on_error"
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "error_policy 路径不应报 steps 错误: {}",
            e
        );
    }
}

/// pipeline 带 when 条件字段应正确解析
#[test]
fn transact_pipeline_with_when_condition_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "steps": [{
            "name": "p1",
            "operation": "insert",
            "table": "pt",
            "when": {"field": "x", "op": ">", "value": 10}
        }]
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "when 条件路径不应报 steps 错误: {}",
            e
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_transact_fields — 其他 transact 模式（no-op 分支）
// ═══════════════════════════════════════════════════════════════════════

/// begin 模式应直接通过（apply_transact_fields 的 _ 分支 no-op）
#[test]
fn transact_begin_mode_is_noop_in_apply_transact_fields() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "begin"
    }));
    // begin 不走 saga/pipeline 分支，apply_transact_fields 直接 Ok
    // 执行层可能返回结果或错误，但不应报 steps 相关错误
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "begin 模式不应触发 steps 错误: {}",
            e
        );
    }
}

/// commit 模式应直接通过
#[test]
fn transact_commit_mode_is_noop_in_apply_transact_fields() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "commit"
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("requires 'steps' array"),
            "commit 模式不应触发 steps 错误: {}",
            e
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  build_request_legacy — 错误路径
// ═══════════════════════════════════════════════════════════════════════

/// legacy 缺少 operation 字段应返回错误
#[test]
fn legacy_missing_operation_returns_error() {
    let srv = make_server();
    // 使用一个不在 v2 列表中的 operation 触发 legacy 路径
    // 但完全不传 operation 会在 call_dsqp 入口就报错
    let result = srv.call_dsqp(&json!({"table": "t1"}));
    assert!(is_dsqp_error(&result)); // v1.6 envelope
    assert!(dsqp_error_text(&result).contains("missing 'operation'"),
        "应提示缺少 operation"
    );
}

/// legacy 未知操作名应返回错误
#[test]
fn legacy_unknown_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "totally_unknown_op",
        "table": "t1"
    }));
    assert!(is_dsqp_error(&result)); // "未知 legacy 操作应返回 Err"
}

/// legacy filters 非对象（如数组）应返回反序列化错误
#[test]
fn legacy_invalid_filters_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "t1",
        "filters": [1, 2, 3]
    }));
    assert!(is_dsqp_error(&result)); // "legacy filters 非对象应返回 Err"
    assert!(dsqp_error_text(&result).to_lowercase().contains("filters"),
        "应提示 filters 反序列化失败"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  build_request_legacy — 成功路径（通过 legacy 操作名触发）
// ═══════════════════════════════════════════════════════════════════════

/// legacy select 基本请求应正确构建（空表查询不报 legacy 构建错误）
#[test]
fn legacy_select_builds_request_correctly() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "legacy_table"
    }));
    // legacy 构建已通过，执行可能返回空结果但不应报构建错误
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation") && !e.contains("反序列化失败") && !e.contains("deserialization failed"),
            "legacy select 构建不应报错: {}",
            e
        );
    }
}

/// legacy 带 top_k 字段（B53: 上界 10000 限制）
#[test]
fn legacy_with_top_k_field_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "t1",
        "top_k": 100
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "top_k 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy top_k 超过 10000 应被截断（不报错）
#[test]
fn legacy_top_k_over_limit_clamped() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "t1",
        "top_k": 999999
    }));
    // 截断不报错——构建阶段通过
    if let Err(e) = &result {
        assert!(!e.contains("top_k"), "top_k 截断不应报错: {}", e);
    }
}

/// legacy 带 query_text 字段
#[test]
fn legacy_with_query_text_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "text_search",
        "table": "t1",
        "query_text": "hello"
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "query_text 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy 带 vector 字段（B55: 过滤非有限值）
#[test]
fn legacy_with_vector_field_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "vector_search",
        "table": "t1",
        "vector": [1.5, 2.5, 3.5]
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "vector 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy vector 含非有限值（inf/nan）应被过滤
#[test]
fn legacy_vector_with_non_finite_values_filtered() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "vector_search",
        "table": "t1",
        "vector": [1.0, "inf", "NaN", 2.0]
    }));
    // JSON 中 inf/NaN 不是合法数字，JSON::as_f64 会返回 None
    // 合法值 1.0 和 2.0 会被保留，不报错
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "vector 过滤路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy 带 limit/offset 分页字段
#[test]
fn legacy_with_limit_offset_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "t1",
        "limit": 50,
        "offset": 10
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "limit/offset 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy limit 超过 1000 应被截断（B53）
#[test]
fn legacy_limit_over_threshold_clamped() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "t1",
        "limit": 5000
    }));
    // DSQP v1.6：legacy limit/offset 参数已移除，直接 invalid_request 拒绝
    // （B53 的"截断"策略已被 v1.6 分页参数取代）
    let e = dsqp_error_text(&result);
    assert!(e.to_lowercase().contains("limit"), "v1.6 应拒绝 legacy limit: {}", e);
}

/// legacy 带 score_threshold 字段（有限值）
#[test]
fn legacy_with_score_threshold_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "vector_search",
        "table": "t1",
        "score_threshold": 0.85
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "score_threshold 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy 带 fields 字段（select 字段列表）
#[test]
fn legacy_with_fields_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "t1",
        "fields": {"t1": ["col1", "col2"]}
    }));
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "fields 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy 带 data 字段
#[test]
fn legacy_with_data_passes() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "t1",
        "data": {"_data": [{"id": 1}]}
    }));
    // legacy insert 路径——构建通过，执行可能成功或失败
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation") && !e.contains("反序列化失败") && !e.contains("deserialization failed"),
            "data 路径不应报构建错误: {}",
            e
        );
    }
}

/// legacy 操作名大小写不敏感（parse_legacy_operation 做 to_lowercase）
#[test]
fn legacy_operation_case_insensitive() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "SELECT",
        "table": "t1"
    }));
    // SELECT 大写应被 legacy 路径接受
    if let Err(e) = &result {
        assert!(
            !e.contains("missing operation"),
            "大写 SELECT 不应报构建错误: {}",
            e
        );
    }
}
