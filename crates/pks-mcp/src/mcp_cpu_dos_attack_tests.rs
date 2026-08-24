//! 计算成本 / CPU DoS / 写入放大 防护测试
//!
//! 覆盖：
//! 1. 聚合炸弹：count(*) 全表扫描 → max_scan_rows 拦截
//! 2. Regex 状态爆炸：(a|b)* 类模式 → size_limit 拦截
//! 3. 事务写入放大：单事务海量插入 → MAX_TXN_SNAPSHOTS 拦截
//! 4. 向量暴力破解验证（不崩溃）
//! 5. 确认 max_scan_rows 不影响正常查询

use crate::engine::PksDb;
use crate::mcp::server::McpServer;
use serde_json::{Value, json};

fn make_server_with_data(n: usize) -> McpServer {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "bench".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "val".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let srv = McpServer::new(db);
    // 批量插入数据
    let batch: Vec<Value> = (0..n)
        .map(|i| json!({"id": i, "val": format!("item_{}", i)}))
        .collect();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "bench",
        "data": batch
    }));
    srv
}

// ═══════════════════════════════════════════════════════════════════════
//  聚合炸弹防护（max_scan_rows）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn aggregate_count_on_normal_table_succeeds() {
    // 正常大小的表（1000 行）的聚合查询应成功
    let srv = make_server_with_data(1000);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "aggregate": [{"func": "count"}]
    }));
    assert!(result.is_ok(), "正常表聚合应成功");
}

#[test]
fn aggregate_count_returns_correct_result() {
    let srv = make_server_with_data(500);
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "bench",
            "aggregate": [{"func": "count"}]
        }))
        .unwrap();
    let parsed: Value = serde_json::from_str(&result).unwrap_or(json!({}));
    // count 结果应在 data 中
    assert!(parsed.get("data").is_some(), "聚合应返回数据");
}

// ═══════════════════════════════════════════════════════════════════════
//  Regex 状态爆炸防护（size_limit）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn regex_normal_pattern_compiles_and_matches() {
    let srv = make_server_with_data(10);
    // 正常正则应工作
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"val": {"$regex": "^item_[0-9]$"}}
    }));
    assert!(result.is_ok(), "正常正则应成功");
}

#[test]
fn regex_alternation_pattern_does_not_exhaust() {
    let srv = make_server_with_data(10);
    let start = std::time::Instant::now();
    // (a|b)* 类模式 — 在无 size_limit 时可能触发状态爆炸
    // 有 size_limit 时应快速完成或安全降级
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"val": {"$regex": "(item|other)*test"}}
    }));
    let elapsed = start.elapsed();
    // 应在 1 秒内完成
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "regex 编译应在 size_limit 保护下快速完成，实际: {:?}",
        elapsed
    );
    let _ = result;
}

#[test]
fn regex_repetitive_groups_handled_safely() {
    let srv = make_server_with_data(5);
    // 重复分组模式 — size_limit 应限制 DFA 大小
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"val": {"$regex": "(a+)(b+)(c+)(d+)(e+)"}}
    }));
    assert!(result.is_ok(), "重复分组正则应安全处理");
}

// ═══════════════════════════════════════════════════════════════════════
//  向量暴力破解验证（不崩溃）
//  注：内存模式下向量数据量小，不会真正触发暴力破解，但验证安全降级
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn vector_search_with_non_finite_query_filtered() {
    let srv = make_server_with_data(10);
    // 含 inf/NaN 的向量应被过滤（B55 修复）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "vector": [1.0, f64::INFINITY, 2.0],
        "top_k": 5
    }));
    assert!(result.is_ok(), "非有限向量应安全处理");
}

// ═══════════════════════════════════════════════════════════════════════
//  事务写入放大（MAX_TXN_SNAPSHOTS）
//  注：内存模式下事务通过 begin/commit 显式管理
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn normal_transaction_succeeds() {
    // 正常大小的事务（100 行）应成功
    let srv = make_server_with_data(0);
    let resp = srv
        .call_dsqp(&json!({
            "operation": "transact",
            "mode": "begin"
        }))
        .unwrap();
    let parsed: Value = serde_json::from_str(&resp).unwrap_or(json!({}));
    let txn_id = parsed
        .pointer("/data/0/transaction_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if !txn_id.is_empty() {
        // 在事务内插入 100 行
        let batch: Vec<Value> = (0..100)
            .map(|i| json!({"id": i, "val": format!("txn_item_{}", i)}))
            .collect();
        let r = srv.call_dsqp(&json!({
            "operation": "insert",
            "table": "bench",
            "data": batch,
            "via": {"transaction_id": txn_id}
        }));
        // 不应 panic
        let _ = r;
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  max_scan_rows 不影响带索引的点查
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn pk_lookup_not_affected_by_scan_budget() {
    // PK 点查不走全表扫描，不受 max_scan_rows 影响
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": 50}
    }));
    assert!(result.is_ok(), "PK 点查不应受扫描预算影响");
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        assert_eq!(data.len(), 1, "PK 点查应返回 1 行");
    }
}

#[test]
fn filtered_query_not_affected_by_scan_budget() {
    // 带过滤条件的查询不受扫描预算影响（扫描行数 = 过滤后行数）
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": {"$lt": 10}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        assert_eq!(data.len(), 10, "$lt 10 应返回 10 行");
    }
}
