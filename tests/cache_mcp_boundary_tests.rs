//! cache 与 mcp 模块边界值测试（阶段 2 深度加固补充）
//!
//! 对标源文件：
//! - src/cache/row_cache.rs     — 全局行缓存（get/put/invalidate/clear/stats）
//! - src/cache/result_cache.rs  — 全局查询结果缓存（get/put/invalidate_table）
//! - src/cache/plan_cache.rs    — 查询计划缓存（PlanCache 实例 + 全局 get/put）
//! - src/mcp/server/jsonrpc.rs  — JSON-RPC 2.0 响应构造
//! - src/mcp/server/tools_route.rs — 9 操作智能路由
//! - src/protocol/response_error.rs — DsqpSuggestion 修正建议
//!
//! 全局静态缓存（ROW_CACHE / QUERY_CACHE）进程内无法重置命中计数，
//! 故触及全局状态的用例经 GLOBAL_GUARD 串行化，并用唯一 key 隔离累积状态。

use pks_db::cache::plan_cache::{CachedQueryPlan, PlanCache};
use pks_db::cache::result_cache;
use pks_db::cache::row_cache;
use pks_db::mcp::server::jsonrpc::{self, JsonRpcResponse};
use pks_db::mcp::server::tools_route::route_operation;
use pks_db::protocol::{DsqpError, DsqpErrorCode, DsqpOperation, DsqpResponse, DsqpSuggestion};
use pks_db::storage::pks_backend::{CompactValue, Row};
use rstest::rstest;
use serde_json::{Value, json};
use smallvec::smallvec;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// ============================================================================
// 串行化锁：全局静态缓存无法重置，所有触及全局状态的用例经此锁串行化。
// ============================================================================

static GLOBAL_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 全局递增计数器，为每个用例生成唯一标识，隔离全局缓存累积状态。
static UNIQ: AtomicU64 = AtomicU64::new(0);

/// 生成跨用例/跨进程唯一的标识串。
fn unique(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::SeqCst);
    format!("cmb_{}_{}_{:x}", prefix, std::process::id(), n)
}

/// 构造最小 Row fixture（单列 I64 值）。
fn make_row(key: i64, val: i64) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["v".into()]),
        values: smallvec![CompactValue::I64(val)],
    }
}

/// 构造最小 CachedQueryPlan fixture。
fn make_plan(tag: &str) -> CachedQueryPlan {
    CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: vec![tag.into()],
        is_join: false,
        is_pk_equality: false,
        pk_value: None,
    }
}

// ============================================================================
// row_cache.rs 边界
// ============================================================================

/// get_row 对从未写入的 key 返回 None。
#[test]
fn row_cache_get_missing_key_returns_none() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange — 唯一表名，确保无历史数据
    let table = unique("rc_miss");

    // Act
    let got = row_cache::get_row(&table, 1);

    // Assert
    assert!(got.is_none(), "未 put 的 key 应返回 None");

    row_cache::clear_row_cache();
}

/// put_row 后 get_row 返回 Some，且行数据（key/字段/值）完整保留。
#[test]
fn row_cache_put_then_get_returns_some_with_correct_data() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange
    let table = unique("rc_put");
    let row = make_row(42, 777);

    // Act
    let arc = row_cache::put_row(&table, 42, row);
    let got = row_cache::get_row(&table, 42);

    // Assert — put 返回的 Arc 与 get 取回的 Arc 内容一致
    assert_eq!(arc.key, 42, "put 返回的 Arc 应携带原 key");
    let got = got.expect("put 后 get 应返回 Some");
    assert_eq!(got.key, 42, "取回的行 key 应一致");
    assert_eq!(*got.field_names, vec!["v".to_string()], "字段名应保留");
    assert_eq!(got.values[0], CompactValue::I64(777), "列值应保留");

    row_cache::clear_row_cache();
}

/// invalidate_row 后该 key 的 get_row 返回 None，但同表其他 key 不受影响。
#[test]
fn row_cache_invalidate_row_then_get_returns_none() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange — 同表两个 key
    let table = unique("rc_inv_row");
    row_cache::put_row(&table, 1, make_row(1, 10));
    row_cache::put_row(&table, 2, make_row(2, 20));

    // Act — 仅失效 key=1
    row_cache::invalidate_row(&table, 1);

    // Assert
    assert!(
        row_cache::get_row(&table, 1).is_none(),
        "被 invalidate 的 key 应返回 None"
    );
    assert!(
        row_cache::get_row(&table, 2).is_some(),
        "未 invalidate 的 key 不应受影响"
    );

    row_cache::clear_row_cache();
}

/// invalidate_table_rows 的失效作用域仅限目标表，且对边界表名（空串/特殊字符）
/// 不 panic。注意：moka invalidate_entries_if 为异步失效，需 run_pending_tasks
/// 才同步可观测（仅 clear_row_cache 公开调用它）；"清除全部行"的端到端契约
/// 由 row_cache_clear_evicts_all_entries 覆盖，此处验证确定性可观测的部分：
/// 不 panic + 不影响其他表。
#[test]
fn row_cache_invalidate_table_rows_is_scoped_and_robust() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange — 表 B 有数据；表 A 无数据
    let table_a = unique("rc_tbl_a");
    let table_b = unique("rc_tbl_b");
    row_cache::put_row(&table_b, 1, make_row(1, 9));

    // Act — 对表 A 及边界表名调用 invalidate_table_rows，不 panic
    row_cache::invalidate_table_rows(&table_a);
    row_cache::invalidate_table_rows("");
    row_cache::invalidate_table_rows("表/含.特 殊:字符");

    // Assert — 其他表的行不受失效作用域影响
    assert!(
        row_cache::get_row(&table_b, 1).is_some(),
        "对其他表调用 invalidate_table_rows 不应影响表 B 的行"
    );

    row_cache::clear_row_cache();
}

/// clear_row_cache 清空全部行缓存，之后所有 key 返回 None，entries 归零。
#[test]
fn row_cache_clear_evicts_all_entries() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange — 写入若干行
    let table = unique("rc_clr");
    row_cache::put_row(&table, 1, make_row(1, 1));
    row_cache::put_row(&table, 2, make_row(2, 2));
    assert!(row_cache::get_row(&table, 1).is_some(), "前置：应命中");

    // Act
    row_cache::clear_row_cache();

    // Assert
    assert!(row_cache::get_row(&table, 1).is_none(), "clear 后应失效");
    assert!(row_cache::get_row(&table, 2).is_none(), "clear 后应失效");
    assert_eq!(
        row_cache::row_cache_stats().entries,
        0,
        "clear 后 entries 应为 0"
    );
}

/// row_cache_stats 的 total_hits 在命中后同步递增（自有原子计数器，非 moka 计数）。
/// entries 字段由 moka entry_count 提供（最终一致），其清零契约由
/// row_cache_clear_evicts_all_entries 确定性地覆盖；此处聚焦 total_hits 边界。
#[test]
fn row_cache_stats_total_hits_increments_on_hit() {
    let _g = GLOBAL_GUARD.lock();
    row_cache::clear_row_cache();

    // Arrange — 记录命中基线（total_hits 为进程级累积，无法重置，故用 delta）
    let table = unique("rc_hits");
    row_cache::put_row(&table, 1, make_row(1, 1));
    let hits_before = row_cache::row_cache_stats().total_hits;

    // Act — 触发一次命中（get_row 命中时同步递增 ROW_HIT_COUNT）
    let _ = row_cache::get_row(&table, 1);
    let stats = row_cache::row_cache_stats();

    // Assert — total_hits 至少递增 1
    assert!(
        stats.total_hits > hits_before,
        "命中后 total_hits 应递增（{} -> {}）",
        hits_before,
        stats.total_hits
    );

    row_cache::clear_row_cache();
}

// ============================================================================
// result_cache.rs 边界
// ============================================================================

/// get 对不存在的 cache key 返回 None。
#[test]
fn result_cache_get_missing_key_returns_none() {
    let _g = GLOBAL_GUARD.lock();
    result_cache::clear();

    // Act
    let got = result_cache::get(&unique("res_miss"));

    // Assert
    assert!(got.is_none(), "未 put 的 key 应返回 None");

    result_cache::clear();
}

/// put 后 get 返回 Some，且响应内容（table/operation）完整保留。
#[test]
fn result_cache_put_then_get_returns_some_with_correct_response() {
    let _g = GLOBAL_GUARD.lock();
    result_cache::clear();

    // Arrange
    let table = unique("res_put");
    let fp = unique("res_fp");
    let response = DsqpResponse::ok("select", &table, vec![], Some(0));

    // Act
    let arc = result_cache::put(fp.clone(), response, None, &table);
    let got = result_cache::get(&fp);

    // Assert
    assert_eq!(arc.table, table, "put 返回的 Arc 应携带原 table");
    let got = got.expect("put 后 get 应返回 Some");
    assert_eq!(got.table, table, "取回响应 table 应一致");
    assert_eq!(got.operation, "select", "取回响应 operation 应一致");

    result_cache::clear();
}

/// invalidate_table 失效指定表的全部缓存，其他表不受影响。
#[test]
fn result_cache_invalidate_table_clears_only_target_table() {
    let _g = GLOBAL_GUARD.lock();
    result_cache::clear();

    // Arrange — 两个表各一条缓存
    let table_a = unique("res_inv_a");
    let table_b = unique("res_inv_b");
    let fp_a = unique("fp_a");
    let fp_b = unique("fp_b");
    result_cache::put(
        fp_a.clone(),
        DsqpResponse::ok("select", &table_a, vec![], None),
        None,
        &table_a,
    );
    result_cache::put(
        fp_b.clone(),
        DsqpResponse::ok("select", &table_b, vec![], None),
        None,
        &table_b,
    );

    // Act — 仅失效表 A
    result_cache::invalidate_table(&table_a);

    // Assert
    assert!(
        result_cache::get(&fp_a).is_none(),
        "表 A 缓存应被失效"
    );
    assert!(
        result_cache::get(&fp_b).is_some(),
        "表 B 缓存不应受影响"
    );

    result_cache::clear();
}

// ============================================================================
// plan_cache.rs 边界
// ============================================================================

/// 全局 get_plan 对未缓存的指纹返回 None。
#[test]
fn plan_cache_global_get_missing_returns_none() {
    // Act + Assert — 唯一指纹确保不命中
    let result = pks_db::cache::plan_cache::get_plan(&unique("plan_miss"));
    assert!(result.is_none(), "未缓存的指纹应返回 None");
}

/// 全局 put_plan 后 get_plan 返回 Some，且计划字段完整保留。
#[test]
fn plan_cache_global_put_then_get_returns_some() {
    // Arrange — 全局缓存无法重置，用唯一指纹隔离
    let fp = unique("plan_put");
    let plan = make_plan("plan_tbl");

    // Act
    pks_db::cache::plan_cache::put_plan(fp.clone(), plan);
    let got = pks_db::cache::plan_cache::get_plan(&fp);

    // Assert
    let got = got.expect("put 后 get 应返回 Some");
    assert_eq!(
        got.involved_tables,
        vec!["plan_tbl".to_string()],
        "计划字段应完整保留"
    );
}

/// PlanCache 实例容量上限触发淘汰：插入超过容量的 key 后，条目数不超过容量，
/// 且最近插入的 key 仍可命中。result_cache 为全局函数（无实例 API、容量 8192），
/// 故在此用可控容量的 PlanCache 实例验证 moka 的容量边界淘汰契约。
#[test]
fn plan_cache_instance_evicts_beyond_capacity() {
    // Arrange — 容量 2 的实例
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(2);

    // Act — 插入 3 个不同 key，超过容量
    cache.insert_plan(unique("k1"), make_plan("t1"));
    cache.insert_plan(unique("k2"), make_plan("t2"));
    let k3 = unique("k3");
    cache.insert_plan(k3.clone(), make_plan("t3"));

    // Assert — 条目数受容量约束，最近插入的 k3 仍命中
    assert!(
        cache.len() <= 2,
        "容量 2 的缓存条目数不应超过 2，实际: {}",
        cache.len()
    );
    assert!(
        cache.get_plan(&k3).is_some(),
        "最近插入的 key 应仍可命中"
    );
}

// ============================================================================
// DsqpSuggestion 构造边界（src/protocol/response_error.rs）
// ============================================================================

/// DsqpSuggestion 仅 message（corrected_query=None）序列化后省略 corrected_query。
#[test]
fn dsqp_suggestion_minimal_omits_corrected_query() {
    // Arrange
    let s = DsqpSuggestion {
        message: "field 'age' missing".into(),
        corrected_query: None,
    };

    // Act
    let v: Value = serde_json::to_value(&s).expect("序列化应成功");

    // Assert — message 保留，corrected_query 被 skip
    assert_eq!(v["message"], "field 'age' missing");
    assert!(
        v.get("corrected_query").is_none(),
        "corrected_query=None 时应省略该字段"
    );
}

/// DsqpSuggestion 携带 corrected_query（嵌套对象）时序列化完整保留结构。
#[test]
fn dsqp_suggestion_with_corrected_query_preserves_nested_value() {
    // Arrange — 嵌套 corrected_query
    let corrected = json!({"operation": "insert", "table": "users", "fields": {"age": 30}});
    let s = DsqpSuggestion {
        message: "did you mean".into(),
        corrected_query: Some(corrected.clone()),
    };

    // Act
    let v: Value = serde_json::to_value(&s).expect("序列化应成功");

    // Assert — 嵌套结构逐层保留
    assert_eq!(v["corrected_query"]["operation"], "insert");
    assert_eq!(v["corrected_query"]["fields"]["age"], 30);
}

/// DsqpSuggestion 空 message 边界：不 panic，序列化后 message 为空串。
#[test]
fn dsqp_suggestion_empty_message_does_not_panic() {
    // Arrange
    let s = DsqpSuggestion {
        message: String::new(),
        corrected_query: Some(json!({})),
    };

    // Act
    let v: Value = serde_json::to_value(&s).expect("序列化应成功");

    // Assert
    assert_eq!(v["message"], "", "空 message 应原样保留");
    assert_eq!(v["corrected_query"], json!({}));
}

/// DsqpError::with_suggestion 构造的错误携带修正建议，且 retryable 委托错误码。
#[test]
fn dsqp_error_with_suggestion_carries_suggestion_and_delegates_retryable() {
    // Arrange — 不可重试的错误码 + 修正建议
    let suggestion = DsqpSuggestion {
        message: "use SELECT instead".into(),
        corrected_query: None,
    };

    // Act
    let err = DsqpError::with_suggestion(
        DsqpErrorCode::OperationNotSupported,
        "operation not allowed",
        suggestion,
    );

    // Assert — 建议挂载且 retryable 委托给错误码
    assert!(
        err.suggestion.is_some(),
        "with_suggestion 应挂载修正建议"
    );
    assert_eq!(
        err.suggestion.as_ref().unwrap().message,
        "use SELECT instead"
    );
    assert_eq!(
        err.retryable(),
        DsqpErrorCode::OperationNotSupported.retryable(),
        "retryable 应委托给错误码"
    );
}

// ============================================================================
// jsonrpc 响应构建边界（src/mcp/server/jsonrpc.rs）
// ============================================================================

/// success 构造的响应 result=Some、error=None，jsonrpc 版本固定为 "2.0"。
#[test]
fn jsonrpc_success_has_result_and_no_error() {
    // Act
    let resp = jsonrpc::success(Some(json!(1)), json!({"ok": true}));

    // Assert
    assert_response_success_invariants(&resp, Some(&json!(1)));
    assert_eq!(resp.result, Some(json!({"ok": true})), "result 应透传");
    assert!(resp.error.is_none(), "success 不应有 error");
}

/// success 以 id=None 构造（notification 风格）时 id 字段为 None。
#[test]
fn jsonrpc_success_with_null_id_omits_id() {
    // Act
    let resp = jsonrpc::success(None, json!(null));

    // Assert
    assert!(resp.id.is_none(), "id=None 时应为 None");
    assert!(resp.result.is_some(), "result 仍应存在");
}

/// error 构造的响应 error=Some（含 code/message）、result=None。
#[test]
fn jsonrpc_error_has_code_message_and_no_result() {
    // Act
    let resp = jsonrpc::error(Some(json!("e1")), -32601, "Method not found");

    // Assert
    assert_eq!(resp.id, Some(json!("e1")), "id 应透传");
    assert!(resp.result.is_none(), "error 不应有 result");
    let err = resp
        .error
        .as_ref()
        .expect("error 应存在");
    assert_eq!(err.code, -32601, "code 应精确保留");
    assert_eq!(err.message, "Method not found", "message 应精确保留");
    assert!(err.data.is_none(), "无 data 时 data 应为 None");
}

/// error_with_data 构造的响应携带嵌套 data，且 code/message 不丢失。
#[test]
fn jsonrpc_error_with_data_preserves_nested_data() {
    // Arrange
    let data = json!({"field": "age", "line": 7});

    // Act
    let resp = jsonrpc::error_with_data(Some(json!(5)), -32602, "Invalid params", data.clone());

    // Assert
    let err = resp.error.as_ref().expect("error 应存在");
    assert_eq!(err.code, -32602);
    assert_eq!(err.message, "Invalid params");
    assert_eq!(err.data, Some(data), "嵌套 data 应完整保留");
}

/// 直接构造 JsonRpcResponse（绕过构造函数）不强制 result/error 互斥，不 panic。
/// 虽然构造函数保证互斥，但结构体本身应允许直接构造以兼容历史/边界场景。
#[test]
fn jsonrpc_direct_construction_does_not_enforce_exclusion() {
    // Act — 直接构造（result 与 error 同时 Some）
    let resp = JsonRpcResponse {
        jsonrpc: "2.0",
        id: None,
        result: Some(json!("ok")),
        error: Some(jsonrpc::JsonRpcError {
            code: -1,
            message: "weird".into(),
            data: None,
        }),
    };

    // Assert — 不 panic，两字段共存
    assert!(resp.result.is_some());
    assert!(resp.error.is_some());
    assert_eq!(resp.jsonrpc, "2.0");
}

// ============================================================================
// tools_route 路由边界（src/mcp/server/tools_route.rs）
// ============================================================================

/// route_operation 对未知操作返回错误，且错误消息回显未知操作名并列出合法操作。
#[test]
fn tools_route_unknown_operation_returns_error_with_name() {
    // Arrange
    let unknown = unique("bogus_op");
    let args = json!({});

    // Act
    let result = route_operation(&unknown, &args);

    // Assert
    let err = result.expect_err("未知操作应返回错误");
    assert!(err.contains("unknown operation"), "应提示 unknown operation");
    assert!(err.contains(&unknown), "错误应回显未知操作名");
    for legal in [
        "insert", "query", "update", "delete", "transact", "memory", "watch", "graph", "actuate",
    ] {
        assert!(err.contains(legal), "错误应列出合法操作 {legal}");
    }
}

/// route_operation 对 9 个已知操作（空参数）路由到各自的默认内部操作。
/// 参数化覆盖全部合法入口的默认分派边界（铁律 22：>3 处参数化）。
#[rstest]
#[case::insert("insert", DsqpOperation::Insert)]
#[case::query("query", DsqpOperation::Select)]
#[case::update("update", DsqpOperation::Update)]
#[case::delete("delete", DsqpOperation::Delete)]
#[case::transact("transact", DsqpOperation::Saga)]
#[case::memory("memory", DsqpOperation::Remember)]
#[case::watch("watch", DsqpOperation::Observe)]
#[case::graph("graph", DsqpOperation::GraphQueryEdge)]
#[case::actuate("actuate", DsqpOperation::Actuate)]
fn tools_route_known_operation_default_dispatch(
    #[case] op: &str,
    #[case] expected: DsqpOperation,
) {
    // Arrange — 空参数，触发各子路由的默认分支
    let args = json!({});

    // Act
    let result = route_operation(op, &args).expect("已知操作应路由成功");

    // Assert
    assert_eq!(
        result, expected,
        "操作 {op:?} 的默认分派应为 {expected:?}"
    );
}

/// route_operation 对空字符串操作返回错误（落入 _ 分支）。
#[test]
fn tools_route_empty_string_operation_returns_error() {
    // Act
    let result = route_operation("", &json!({}));

    // Assert
    let err = result.expect_err("空操作应返回错误");
    assert!(err.contains("unknown operation"));
}

// ============================================================================
// 辅助断言
// ============================================================================

/// 校验成功响应的公共不变量：jsonrpc 版本 + id 透传 + result 存在 + error 不存在。
fn assert_response_success_invariants(resp: &JsonRpcResponse, expected_id: Option<&Value>) {
    assert_eq!(resp.jsonrpc, "2.0", "jsonrpc 版本应固定为 2.0");
    assert_eq!(resp.id.as_ref(), expected_id, "id 应透传");
    assert!(resp.result.is_some(), "成功响应应有 result");
    assert!(resp.error.is_none(), "成功响应不应有 error");
}
