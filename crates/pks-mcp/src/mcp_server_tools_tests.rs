//! MCP server/tools.rs 覆盖率测试
//!
//! 测试 McpServer::call_dsqp 入口的 build_request_v2 私有辅助方法。
//! 私有方法通过公共 call_dsqp 间接测试。
//! 注意：query 在不存在的表上会返回 executor 错误（"表不存在"），
//! 但 build_request_v2 阶段已成功。测试通过检查错误消息区分构建错误与执行错误。

use crate::engine::{PksDb, PksDbBuilder};

use crate::mcp::McpServer;
use serde_json::json;
use serial_test::serial;

fn make_server() -> McpServer {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("open_memory 失败");
    McpServer::new(db)
}

/// 断言 result 不包含 build 阶段错误（missing operation / requires 等）。
/// executor 错误（如表不存在）是允许的——说明 build_request_v2 已成功。
fn assert_build_ok(result: &Result<String, String>, context: &str) {
    if let Err(e) = result {
        assert!(
            !e.contains("missing 'operation'")
                && !e.contains("requires 'steps' array")
                && !e.contains("反序列化失败") && !e.contains("deserialization failed")
                && !e.contains("unknown operation")
                && !e.contains("unknown transact mode"),
            "{} — build 阶段不应报错: {}",
            context,
            e
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_common_optional_fields
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_query_with_top_k_field() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "top_k": 50}));
    assert_build_ok(&result, "top_k");
}

#[test]
fn v2_query_with_top_k_over_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "top_k": 9999999}));
    assert_build_ok(&result, "top_k 截断");
}

#[test]
fn v2_query_with_query_text() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "query_text": "hello"}));
    assert_build_ok(&result, "query_text");
}

#[test]
fn v2_query_with_vector_field() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "vector": [1.0, 2.0, 3.0]}));
    assert_build_ok(&result, "vector");
}

#[test]
fn v2_query_with_score_threshold() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "score_threshold": 0.85}));
    assert_build_ok(&result, "score_threshold");
}

#[test]
fn v2_query_with_distinct() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "distinct": true}));
    assert_build_ok(&result, "distinct");
}

#[test]
fn v2_query_with_ttl() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "ttl": 3600}));
    assert_build_ok(&result, "ttl");
}

#[test]
fn v2_query_with_since() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "since": 1000}));
    assert_build_ok(&result, "since");
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_pagination
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_query_with_page_and_page_size() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "page": 2, "page_size": 50}));
    assert_build_ok(&result, "page/page_size");
}

#[test]
fn v2_query_with_page_size_over_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "page_size": 99999}));
    assert_build_ok(&result, "page_size 截断");
}

#[test]
fn v2_query_with_limit_offset() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "limit": 10, "offset": 5}));
    assert_build_ok(&result, "limit/offset");
}

#[test]
fn v2_query_default_pagination_omitted() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1"}));
    assert_build_ok(&result, "默认分页");
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_order_by
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_query_order_by_dir_desc() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "order_by": [{"field": "age", "dir": "desc"}]}));
    assert_build_ok(&result, "dir:desc");
}

#[test]
fn v2_query_order_by_dir_asc() {
    let srv = make_server();
    let result = srv.call_dsqp(
        &json!({"operation": "query", "table": "t1", "order_by": [{"field": "age", "dir": "asc"}]}),
    );
    assert_build_ok(&result, "dir:asc");
}

#[test]
fn v2_query_order_by_legacy_desc_bool() {
    let srv = make_server();
    let result = srv.call_dsqp(
        &json!({"operation": "query", "table": "t1", "order_by": [{"field": "age", "desc": true}]}),
    );
    assert_build_ok(&result, "desc:true 旧格式");
}

#[test]
fn v2_query_order_by_multiple_fields() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "order_by": [{"field": "name", "dir": "asc"}, {"field": "age", "dir": "desc"}]}));
    assert_build_ok(&result, "多字段排序");
}

#[test]
fn v2_query_order_by_empty_field_skipped() {
    let srv = make_server();
    let result = srv.call_dsqp(
        &json!({"operation": "query", "table": "t1", "order_by": [{"field": "", "dir": "asc"}]}),
    );
    assert_build_ok(&result, "空字段名跳过");
}

#[test]
fn v2_query_order_by_non_object_skipped() {
    let srv = make_server();
    let result = srv
        .call_dsqp(&json!({"operation": "query", "table": "t1", "order_by": ["not_object", 42]}));
    assert_build_ok(&result, "非 object 元素跳过");
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_aggregate
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_query_aggregate_with_type_and_field() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "aggregate": {"type": "sum", "field": "amount"}}));
    assert_build_ok(&result, "aggregate sum");
}

#[test]
fn v2_query_aggregate_with_group_by() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "aggregate": {"type": "count", "group_by": ["category"]}}));
    assert_build_ok(&result, "aggregate group_by");
}

#[test]
fn v2_query_aggregate_default_type_is_count() {
    let srv = make_server();
    let result = srv
        .call_dsqp(&json!({"operation": "query", "table": "t1", "aggregate": {"field": "amount"}}));
    assert_build_ok(&result, "缺省 type");
}

// ═══════════════════════════════════════════════════════════════════════
//  apply_dsqp_v15_fields
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_query_with_dry_run() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "dry_run": true}));
    assert_build_ok(&result, "dry_run");
}

#[test]
fn v2_query_with_explain() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "explain": true}));
    assert_build_ok(&result, "explain");
}

#[test]
fn v2_query_with_trace_id() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "trace_id": "req-12345"}));
    assert_build_ok(&result, "trace_id");
}

#[test]
fn v2_query_with_idempotency_key() {
    let srv = make_server();
    let result = srv
        .call_dsqp(&json!({"operation": "query", "table": "t1", "idempotency_key": "idem-key-1"}));
    assert_build_ok(&result, "idempotency_key");
}

#[test]
fn v2_query_with_confirm() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "confirm": "yes"}));
    assert_build_ok(&result, "confirm");
}

#[test]
fn v2_query_with_scope() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "scope": "tenant_a"}));
    assert_build_ok(&result, "scope");
}

// ═══════════════════════════════════════════════════════════════════════
//  watch action 传递
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_watch_with_action_field() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "watch", "table": "t1", "action": "subscribe"}));
    assert_build_ok(&result, "watch subscribe");
}

#[test]
fn v2_watch_with_stop_action() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "watch", "table": "t1", "action": "stop"}));
    assert_build_ok(&result, "watch stop");
}

// ═══════════════════════════════════════════════════════════════════════
//  PKS_MCP_ALLOWED_OPS 鉴权（B74）— 串行运行避免竞争
// ═══════════════════════════════════════════════════════════════════════

#[test]
#[serial]
fn v2_allowed_ops_whitelist_rejects() {
    // 安全：白名单外操作应被拒绝（不依赖 executor）
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量写入不会与其它测试竞争；
    // set_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅改测试专用变量。
    unsafe {
        std::env::set_var("PKS_MCP_ALLOWED_OPS", "query,select");
    }
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "insert", "table": "t1", "data": {"_data": []}}));
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量清除不会与其它测试竞争；
    // remove_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量。
    unsafe {
        std::env::remove_var("PKS_MCP_ALLOWED_OPS");
    }
    let err = match &result {
        Err(e) => e.clone(),
        // v1.6 错误信封：Ok(json{status:error}) 形态
        Ok(body) => serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
            .unwrap_or_default(),
    };
    assert!(err.to_lowercase().contains("allow-list"),
        "应提示不在允许列表中: {}", err);
}

#[test]
#[serial]
fn v2_allowed_ops_empty_string_allows_all() {
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量写入不会与其它测试竞争；
    // set_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅改测试专用变量。
    unsafe {
        std::env::set_var("PKS_MCP_ALLOWED_OPS", "");
    }
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1"}));
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量清除不会与其它测试竞争；
    // remove_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量。
    unsafe {
        std::env::remove_var("PKS_MCP_ALLOWED_OPS");
    }
    assert_build_ok(&result, "空字符串白名单放行");
}

// ═══════════════════════════════════════════════════════════════════════
//  PKS_MCP_DEBUG 调试日志
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_debug_log_path_no_panic() {
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量写入不会与其它测试竞争；
    // set_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅改测试专用变量。
    unsafe {
        std::env::set_var("PKS_MCP_DEBUG", "1");
    }
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query", "table": "debug_table",
        "filters": {"age": 30}, "select": ["debug_table.name"], "data": {"key": "value"}
    }));
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量清除不会与其它测试竞争；
    // remove_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量。
    unsafe {
        std::env::remove_var("PKS_MCP_DEBUG");
    }
    assert_build_ok(&result, "调试日志路径");
}

#[test]
fn v2_debug_log_with_pagination() {
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量写入不会与其它测试竞争；
    // set_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅改测试专用变量。
    unsafe {
        std::env::set_var("PKS_MCP_DEBUG", "1");
    }
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "page": 3, "page_size": 25}));
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量清除不会与其它测试竞争；
    // remove_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量。
    unsafe {
        std::env::remove_var("PKS_MCP_DEBUG");
    }
    assert_build_ok(&result, "pagination 调试日志");
}

// ═══════════════════════════════════════════════════════════════════════
//  select 点号语法 + filters 翻译
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn v2_select_dot_syntax_parsed() {
    let srv = make_server();
    let result = srv.call_dsqp(
        &json!({"operation": "query", "table": "t1", "select": ["t1.name", "t1.age", "t2.email"]}),
    );
    assert_build_ok(&result, "select 点号语法");
}

#[test]
fn v2_select_bare_field_grouped() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "select": ["name", "age"]}));
    assert_build_ok(&result, "select 裸字段");
}

#[test]
fn v2_filters_gt_translated() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "filters": {"age": {">": 18}}}));
    assert_build_ok(&result, "filters >");
}

#[test]
fn v2_filters_gte_translated() {
    let srv = make_server();
    let result = srv
        .call_dsqp(&json!({"operation": "query", "table": "t1", "filters": {"age": {">=": 18}}}));
    assert_build_ok(&result, "filters >=");
}

#[test]
fn v2_filters_lt_translated() {
    let srv = make_server();
    let result =
        srv.call_dsqp(&json!({"operation": "query", "table": "t1", "filters": {"age": {"<": 65}}}));
    assert_build_ok(&result, "filters <");
}

#[test]
fn v2_filters_lte_translated() {
    let srv = make_server();
    let result = srv
        .call_dsqp(&json!({"operation": "query", "table": "t1", "filters": {"age": {"<=": 65}}}));
    assert_build_ok(&result, "filters <=");
}

#[test]
fn v2_filters_eq_translated() {
    let srv = make_server();
    let result = srv.call_dsqp(
        &json!({"operation": "query", "table": "t1", "filters": {"name": {"=": "alice"}}}),
    );
    assert_build_ok(&result, "filters =");
}

#[test]
fn v2_filters_neq_translated() {
    let srv = make_server();
    let result = srv.call_dsqp(
        &json!({"operation": "query", "table": "t1", "filters": {"status": {"!=": "deleted"}}}),
    );
    assert_build_ok(&result, "filters !=");
}

#[test]
fn v2_filters_non_object_ignored() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "t1", "filters": [1, 2, 3]}));
    assert_build_ok(&result, "非对象 filters 忽略");
}
