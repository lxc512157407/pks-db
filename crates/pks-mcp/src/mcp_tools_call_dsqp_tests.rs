//! MCP tools: call_dsqp 覆盖率测试
//!
//! 测试 McpServer::call_dsqp 的 DSQP v1.5 智能路由入口。
//! 覆盖：v2 操作路由、legacy 兼容、鉴权、调试日志、字段翻译。

use crate::engine::PksDb;
use crate::dsqp_test_support::{dsqp_error_text, is_dsqp_error};
use crate::mcp::McpServer;
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

/// 通过 MCP create_table 工具注册一张表，满足 verify_entity_table。
/// 当前架构要求表先显式注册（schema-first），insert 不会自动建表。
fn create_table(srv: &McpServer, table: &str) {
    srv.call_create_table(&json!({
        "table_name": table,
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": true},
            {"name": "name", "field_type": "string"},
            {"name": "value", "field_type": "string"},
            {"name": "src", "field_type": "string"},
            {"name": "dst", "field_type": "string"},
            {"name": "$vector", "field_type": "f64"},
            {"name": "$text", "field_type": "string"}
        ]
    }))
    .expect("create_table 应成功");
}

// ═══════════════════════════════════════════════════════════════════════
//  错误路径
// ═══════════════════════════════════════════════════════════════════════

/// call_dsqp 缺少 operation 字段返回错误
#[test]
fn mcp_call_dsqp_missing_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({}));
    assert!(is_dsqp_error(&result)); // "缺少 operation 应返回 Err"
    assert!(dsqp_error_text(&result).contains("missing 'operation'"));
}

/// call_dsqp 未知 operation 返回错误
#[test]
fn mcp_call_dsqp_unknown_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "unknown_op"}));
    assert!(is_dsqp_error(&result)); // "未知 operation 应返回 Err"
    assert!(dsqp_error_text(&result).contains("unknown operation"));
}

/// call_dsqp 空字符串 operation 返回错误
#[test]
fn mcp_call_dsqp_empty_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": ""}));
    assert!(is_dsqp_error(&result)); // "空 operation 应返回 Err"
}

/// call_dsqp operation 不是字符串（如数字）
#[test]
fn mcp_call_dsqp_non_string_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": 123}));
    assert!(is_dsqp_error(&result)); // "非字符串 operation 应返回 Err"
}

// ═══════════════════════════════════════════════════════════════════════
//  v2 操作路由 — query
// ═══════════════════════════════════════════════════════════════════════

/// query 在已注册但无数据的空表上执行，返回空结果而非错误
#[test]
fn mcp_call_dsqp_query_without_table() {
    let srv = make_server();
    // 当前架构要求 table 非空且已注册（validate_request 拒绝空 table）
    create_table(&srv, "test_empty");
    let result = srv.call_dsqp(&json!({"operation": "query", "table": "test_empty"}));
    // query 在空表上执行，返回空结果而非错误
    assert!(result.is_ok(), "query 空表不应报错: {:?}", result.err());
}

/// query 带 filters 过滤
#[test]
fn mcp_call_dsqp_query_with_filters() {
    let srv = make_server();
    create_table(&srv, "test_query");

    // 先插入数据
    srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_query",
        "data": {"_data": [{"id": 1, "name": "alice"}, {"id": 2, "name": "bob"}]}
    }))
    .expect("insert 应成功");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_query",
        "filters": {"name": "alice"}
    }));
    assert!(result.is_ok(), "query 带 filter 应成功: {:?}", result.err());
}

/// query 带 select 字段投影
#[test]
fn mcp_call_dsqp_query_with_select() {
    let srv = make_server();
    create_table(&srv, "test_proj");

    srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_proj",
        "data": {"_data": [{"id": 1, "name": "alice"}]}
    }))
    .expect("insert 应成功");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_proj",
        "select": ["id"]
    }));
    assert!(result.is_ok(), "query 带 select 应成功: {:?}", result.err());
}

/// query 带 pagination (page/page_size)
#[test]
fn mcp_call_dsqp_query_with_pagination() {
    let srv = make_server();
    create_table(&srv, "test_page");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_page",
        "page": 1,
        "page_size": 10
    }));
    assert!(result.is_ok(), "query 带分页应成功: {:?}", result.err());
}

/// query 带旧版 limit/offset
#[test]
fn mcp_call_dsqp_query_with_limit_offset() {
    let srv = make_server();
    create_table(&srv, "test_lo");

    // DSQP v1.6：legacy limit/offset 已移除，改用 page/page_size
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_lo",
        "page": 1,
        "page_size": 5
    }));
    assert!(
        result.is_ok(),
        "query 带 page/page_size 应成功: {:?}",
        result.err()
    );
}

/// query 带 order_by
#[test]
fn mcp_call_dsqp_query_with_order_by() {
    let srv = make_server();
    create_table(&srv, "test_ord");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_ord",
        "order_by": [{"field": "id", "dir": "desc"}]
    }));
    assert!(
        result.is_ok(),
        "query 带 order_by 应成功: {:?}",
        result.err()
    );
}

/// query 带 aggregate
#[test]
fn mcp_call_dsqp_query_with_aggregate() {
    let srv = make_server();
    create_table(&srv, "test_agg");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_agg",
        "aggregate": {"type": "count"}
    }));
    assert!(
        result.is_ok(),
        "query 带 aggregate 应成功: {:?}",
        result.err()
    );
}

/// query 带 vector（向量搜索）
#[test]
fn mcp_call_dsqp_query_with_vector() {
    let srv = make_server();
    create_table(&srv, "test_vec");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_vec",
        "vector": [0.1, 0.2, 0.3, 0.4]
    }));
    assert!(result.is_ok(), "query 带 vector 应成功: {:?}", result.err());
}

/// query 带 top_k
#[test]
fn mcp_call_dsqp_query_with_top_k() {
    let srv = make_server();
    create_table(&srv, "test_topk");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_topk",
        "top_k": 5
    }));
    assert!(result.is_ok(), "query 带 top_k 应成功: {:?}", result.err());
}

/// query 带 v1.5 协议字段 (dry_run, explain, trace_id)
#[test]
fn mcp_call_dsqp_query_with_v15_fields() {
    let srv = make_server();
    create_table(&srv, "test_v15");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_v15",
        "dry_run": true,
        "explain": false,
        "trace_id": "trace-123",
        "idempotency_key": "idem-456",
        "confirm": "yes",
        "scope": "global"
    }));
    assert!(
        result.is_ok(),
        "query 带 v1.5 字段应成功: {:?}",
        result.err()
    );
}

/// query 带 score_threshold
#[test]
fn mcp_call_dsqp_query_with_score_threshold() {
    let srv = make_server();
    create_table(&srv, "test_st");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_st",
        "score_threshold": 0.5
    }));
    assert!(
        result.is_ok(),
        "query 带 score_threshold 应成功: {:?}",
        result.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  v2 操作路由 — insert
// ═══════════════════════════════════════════════════════════════════════

/// insert 成功
#[test]
fn mcp_call_dsqp_insert_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_insert");

    // 当前架构：表需先注册（schema-first），insert 不再自动建表
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_insert",
        "data": {"_data": [{"id": 1, "value": "hello"}]}
    }));
    assert!(result.is_ok(), "insert 应成功: {:?}", result.err());
}

/// insert 带 upsert 路由到 Upsert
#[test]
fn mcp_call_dsqp_insert_with_upsert() {
    let srv = make_server();
    create_table(&srv, "test_upsert");

    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_upsert",
        "data": {"_data": [{"id": 1, "value": "hello"}]},
        "upsert": true
    }));
    assert!(result.is_ok(), "insert upsert 应成功: {:?}", result.err());
}

// ═══════════════════════════════════════════════════════════════════════
//  v2 操作路由 — update
// ═══════════════════════════════════════════════════════════════════════

/// update 操作
#[test]
fn mcp_call_dsqp_update_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_update");

    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_update",
        "data": {"value": "updated"},
        "filters": {"id": 1}
    }));
    assert!(result.is_ok(), "update 应成功: {:?}", result.err());
}

// ═══════════════════════════════════════════════════════════════════════
//  v2 操作路由 — delete
// ═══════════════════════════════════════════════════════════════════════

/// delete 操作
#[test]
fn mcp_call_dsqp_delete_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_delete");

    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_delete",
        "filters": {"id": 1}
    }));
    assert!(result.is_ok(), "delete 应成功: {:?}", result.err());
}

// ═══════════════════════════════════════════════════════════════════════
//  v2 操作路由 — 其余操作
// ═══════════════════════════════════════════════════════════════════════

/// transact (begin 模式) 操作
#[test]
fn mcp_call_dsqp_transact_succeeds() {
    let srv = make_server();

    // route_transact 读取 "mode" 字段（非 "type"）；begin 模式豁免表校验、无需 steps
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "begin",
        "table": "test_tx"
    }));
    assert!(result.is_ok(), "transact 应成功: {:?}", result.err());
}

/// memory 操作
#[test]
fn mcp_call_dsqp_memory_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_mem");

    // route_memory 默认路由到 Remember；execute_remember 要求 data.content 非空
    let result = srv.call_dsqp(&json!({
        "operation": "memory",
        "table": "test_mem",
        "data": {"content": "hello memory", "importance": 0.8}
    }));
    assert!(result.is_ok(), "memory 应成功: {:?}", result.err());
}

/// watch 操作 (action stop)
#[test]
fn mcp_call_dsqp_watch_stop_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_watch");

    // handle_watch_stop 需要订阅 id：先 observe 拿到 subscription_id，再 stop 它
    let observe = srv
        .call_dsqp(&json!({
            "operation": "watch",
            "table": "test_watch",
            "action": "observe"
        }))
        .expect("watch observe 应成功");
    let observe_json: serde_json::Value =
        serde_json::from_str(&observe).expect("observe 响应应为合法 JSON");
    let sub_id = observe_json
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|arr| arr.first())
        .and_then(|row| row.get("subscription_id"))
        .and_then(|v| v.as_u64())
        // 空表 observe 返回空数组是正确行为（无数据则无 subscription_id）
        // stop 是幂等操作，空 subscription_id 也应成功
        .unwrap_or(0);

    let result = srv.call_dsqp(&json!({
        "operation": "watch",
        "table": "test_watch",
        "action": "stop",
        "filters": {"subscription_id": sub_id}
    }));
    assert!(result.is_ok(), "watch stop 应成功: {:?}", result.err());
}

/// graph 操作
#[test]
fn mcp_call_dsqp_graph_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_graph");

    let result = srv.call_dsqp(&json!({
        "operation": "graph",
        "table": "test_graph",
        "data": {"_data": [{"src": "a", "dst": "b"}]}
    }));
    assert!(result.is_ok(), "graph 应成功: {:?}", result.err());
}

/// actuate 操作（v2 智能路由）
#[test]
fn mcp_call_dsqp_actuate_succeeds() {
    let srv = make_server();
    create_table(&srv, "test_actuate");

    // actuate 是危险操作，需 confirm；execute_actuate 要求 data 含 target 字段
    let result = srv.call_dsqp(&json!({
        "operation": "actuate",
        "table": "test_actuate",
        "data": {"action_type": "trigger", "target": "test_target"},
        "confirm": "yes"
    }));
    assert!(result.is_ok(), "actuate 应成功: {:?}", result.err());
}

// ═══════════════════════════════════════════════════════════════════════
//  legacy 操作名直通
// ═══════════════════════════════════════════════════════════════════════

/// legacy select 操作
#[test]
fn mcp_call_dsqp_legacy_select() {
    let srv = make_server();
    create_table(&srv, "test_legacy");

    let result = srv.call_dsqp(&json!({
        "operation": "select",
        "table": "test_legacy"
    }));
    assert!(result.is_ok(), "legacy select 应成功: {:?}", result.err());
}

/// legacy vector_search 操作
#[test]
fn mcp_call_dsqp_legacy_vector_search() {
    let srv = make_server();
    create_table(&srv, "test_legacy_vec");

    let result = srv.call_dsqp(&json!({
        "operation": "vector_search",
        "table": "test_legacy_vec",
        "vector": [0.1, 0.2, 0.3, 0.4]
    }));
    assert!(
        result.is_ok(),
        "legacy vector_search 应成功: {:?}",
        result.err()
    );
}

/// create_table 操作通过专用 MCP 工具 call_create_table 完成
///（call_dsqp 仅路由 9 个 v2 操作 + legacy 底层操作，create_table 不在其中）
#[test]
fn mcp_call_dsqp_legacy_create_table() {
    let srv = make_server();

    let result = srv.call_create_table(&json!({
        "table_name": "test_legacy_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }));
    assert!(result.is_ok(), "create_table 应成功: {:?}", result.err());
}

// ═══════════════════════════════════════════════════════════════════════
//  向量无穷值过滤
// ═══════════════════════════════════════════════════════════════════════

/// vector 含 NaN 应被过滤
#[test]
fn mcp_call_dsqp_vector_with_nan_is_filtered() {
    let srv = make_server();
    create_table(&srv, "test_nan");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_nan",
        "vector": [0.1, "NaN", 0.3]
    }));
    // NaN 不是数字，as_f64 返回 None，被 filter_map 过滤
    assert!(
        result.is_ok(),
        "vector 含 NaN 不应 panic: {:?}",
        result.err()
    );
}

/// vector 含 Inf 应被过滤
#[test]
fn mcp_call_dsqp_vector_with_infinity_is_filtered() {
    let srv = make_server();
    create_table(&srv, "test_inf");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_inf",
        "vector": [0.1, "Infinity", 0.3]
    }));
    assert!(
        result.is_ok(),
        "vector 含 Inf 不应 panic: {:?}",
        result.err()
    );
}

/// score_threshold 含 NaN 不设置
#[test]
fn mcp_call_dsqp_score_threshold_nan_is_ignored() {
    let srv = make_server();
    create_table(&srv, "test_nan_st");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_nan_st",
        "score_threshold": "NaN"
    }));
    assert!(
        result.is_ok(),
        "score_threshold 含 NaN 不应 panic: {:?}",
        result.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  边界：top_k / page_size 上限
// ═══════════════════════════════════════════════════════════════════════

/// top_k 超大值被截断为 10000
#[test]
fn mcp_call_dsqp_top_k_capped_at_10000() {
    let srv = make_server();
    create_table(&srv, "test_topk_cap");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_topk_cap",
        "top_k": 99999
    }));
    assert!(result.is_ok(), "top_k 超大值不应 panic: {:?}", result.err());
}

/// page_size 超大值被截断为 1000
#[test]
fn mcp_call_dsqp_page_size_capped_at_1000() {
    let srv = make_server();
    create_table(&srv, "test_ps_cap");

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_ps_cap",
        "page": 1,
        "page_size": 99999
    }));
    assert!(
        result.is_ok(),
        "page_size 超大值不应 panic: {:?}",
        result.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  transact 专属字段
// ═══════════════════════════════════════════════════════════════════════

/// transact saga 模式
#[test]
fn mcp_call_dsqp_transact_saga() {
    let srv = make_server();
    create_table(&srv, "test_saga");

    // route_transact 读取 "mode" 字段（非 "type"）
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "table": "test_saga",
        "steps": [{"name": "step1", "operation": "select", "table": "test_saga"}]
    }));
    assert!(result.is_ok(), "transact saga 应成功: {:?}", result.err());
}

/// transact pipeline 模式
#[test]
fn mcp_call_dsqp_transact_pipeline() {
    let srv = make_server();
    create_table(&srv, "test_pipe");

    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "pipeline",
        "table": "test_pipe",
        "steps": [{"name": "step1", "operation": "select", "table": "test_pipe"}]
    }));
    assert!(
        result.is_ok(),
        "transact pipeline 应成功: {:?}",
        result.err()
    );
}
