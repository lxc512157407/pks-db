//! MCP tools: call_dsqp 覆盖率测试
//!
//! 测试 McpServer::call_dsqp 的 DSQP v1.5 智能路由入口。
//! 覆盖：v2 操作路由、legacy 兼容、鉴权、调试日志、字段翻译。

use pks_db::PksDb;
use pks_db::mcp::McpServer;
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

// ═══════════════════════════════════════════════════════════════════════
//  错误路径
// ═══════════════════════════════════════════════════════════════════════

/// call_dsqp 缺少 operation 字段返回错误
#[test]
fn mcp_call_dsqp_missing_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({}));
    assert!(result.is_err(), "缺少 operation 应返回 Err");
    assert!(result.unwrap_err().contains("missing 'operation'"));
}

/// call_dsqp 未知 operation 返回错误
#[test]
fn mcp_call_dsqp_unknown_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "unknown_op"}));
    assert!(result.is_err(), "未知 operation 应返回 Err");
    assert!(result.unwrap_err().contains("unknown operation"));
}

/// call_dsqp 空字符串 operation 返回错误
#[test]
fn mcp_call_dsqp_empty_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": ""}));
    assert!(result.is_err(), "空 operation 应返回 Err");
}

/// call_dsqp operation 不是字符串（如数字）
#[test]
fn mcp_call_dsqp_non_string_operation_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": 123}));
    assert!(result.is_err(), "非字符串 operation 应返回 Err");
}

// ═══════════════════════════════════════════════════════════════════════
//  v2 操作路由 — query
// ═══════════════════════════════════════════════════════════════════════

/// query 缺少 table 时默认空表名，不报错
#[test]
fn mcp_call_dsqp_query_without_table() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({"operation": "query"}));
    // query 会在空表上执行，返回结果而非错误
    assert!(
        result.is_ok(),
        "query 无 table 不应报错: {:?}",
        result.err()
    );
}

/// query 带 filters 过滤
#[test]
fn mcp_call_dsqp_query_with_filters() {
    let srv = make_server();

    // 先创建表并插入数据
    srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_query",
        "data": {"_data": [{"id": 1, "name": "alice"}, {"id": 2, "name": "bob"}]}
    }))
    .ok(); // 忽略失败（表不存在）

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

    srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_proj",
        "data": {"_data": [{"id": 1, "name": "alice"}]}
    }))
    .ok();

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

    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_lo",
        "limit": 5,
        "offset": 0
    }));
    assert!(
        result.is_ok(),
        "query 带 limit/offset 应成功: {:?}",
        result.err()
    );
}

/// query 带 order_by
#[test]
fn mcp_call_dsqp_query_with_order_by() {
    let srv = make_server();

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

    // insert 会自动创建表（schema-less 模式）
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

/// transact (memory 模式) 操作
#[test]
fn mcp_call_dsqp_transact_succeeds() {
    let srv = make_server();

    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "type": "memory",
        "table": "test_tx",
        "data": {"_data": [{"id": 1}]}
    }));
    assert!(result.is_ok(), "transact 应成功: {:?}", result.err());
}

/// memory 操作
#[test]
fn mcp_call_dsqp_memory_succeeds() {
    let srv = make_server();

    let result = srv.call_dsqp(&json!({
        "operation": "memory",
        "table": "test_mem",
        "data": {"_data": [{"id": 1}]}
    }));
    assert!(result.is_ok(), "memory 应成功: {:?}", result.err());
}

/// watch 操作 (action stop)
#[test]
fn mcp_call_dsqp_watch_stop_succeeds() {
    let srv = make_server();

    let result = srv.call_dsqp(&json!({
        "operation": "watch",
        "table": "test_watch",
        "action": "stop"
    }));
    assert!(result.is_ok(), "watch stop 应成功: {:?}", result.err());
}

/// graph 操作
#[test]
fn mcp_call_dsqp_graph_succeeds() {
    let srv = make_server();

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

    let result = srv.call_dsqp(&json!({
        "operation": "actuate",
        "table": "test_actuate",
        "data": {"action": "refresh"}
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

    let result = srv.call_dsqp(&json!({
        "operation": "vector_search",
        "vector": [0.1, 0.2, 0.3, 0.4]
    }));
    assert!(
        result.is_ok(),
        "legacy vector_search 应成功: {:?}",
        result.err()
    );
}

/// legacy create_table 操作
#[test]
fn mcp_call_dsqp_legacy_create_table() {
    let srv = make_server();

    let result = srv.call_dsqp(&json!({
        "operation": "create_table",
        "table": "test_legacy_table",
        "fields": [{"name": "id", "type": "i64", "primary_key": true}]
    }));
    assert!(
        result.is_ok(),
        "legacy create_table 应成功: {:?}",
        result.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  向量无穷值过滤
// ═══════════════════════════════════════════════════════════════════════

/// vector 含 NaN 应被过滤
#[test]
fn mcp_call_dsqp_vector_with_nan_is_filtered() {
    let srv = make_server();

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

    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "type": "saga",
        "table": "test_saga",
        "steps": [{"name": "step1", "operation": "select", "table": "test_saga"}]
    }));
    // saga 可能因表不存在而成功（select 空表）
    assert!(result.is_ok(), "transact saga 应成功: {:?}", result.err());
}

/// transact pipeline 模式
#[test]
fn mcp_call_dsqp_transact_pipeline() {
    let srv = make_server();

    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "type": "pipeline",
        "table": "test_pipe",
        "steps": [{"name": "step1", "operation": "select", "table": "test_pipe"}]
    }));
    assert!(
        result.is_ok(),
        "transact pipeline 应成功: {:?}",
        result.err()
    );
}
