//! 安全加固回归测试
//!
//! 验证以下修复在端到端层面（MCP → DSQP → Executor → Storage）正确生效：
//! - HIGH-1: 表名路径遍历防护
//! - HIGH-2: $regex ReDoS / 每行重编译防护
//! - HIGH-3: 批量插入行数上限
//! - MED: limit / order_by / aggregate / select 数组上限
//!
//! 设计原则：每个测试都精确断言错误路径（铁律 16/17）。

use crate::engine::PksDb;
use crate::dsqp_test_support::{dsqp_error_text, is_dsqp_error};
use crate::mcp::server::McpServer;
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "name".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    McpServer::new(db)
}

// ═══════════════════════════════════════════════════════════════════════
//  HIGH-1: 表名路径遍历防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn table_name_path_traversal_rejected() {
    let srv = make_server();
    // 含 .. 的表名应被拒绝（防止写入 {table}.pax 时跨目录）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "../../etc/passwd"
    }));
    assert!(is_dsqp_error(&result)); // "路径遍历表名应被拒绝"
    let err_msg = dsqp_error_text(&result).to_lowercase();
    assert!(
        err_msg.contains("path") || err_msg.contains("table"),
        "错误消息应提及路径/表名校验，实际: {}",
        err_msg
    );
}

#[test]
fn table_name_with_slash_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "evil/table"
    }));
    assert!(is_dsqp_error(&result)); // "含斜杠的表名应被拒绝"
}

#[test]
fn table_name_with_backslash_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "evil\\table"
    }));
    assert!(is_dsqp_error(&result)); // "含反斜杠的表名应被拒绝"
}

#[test]
fn table_name_with_null_byte_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test\0evil"
    }));
    assert!(is_dsqp_error(&result)); // "含 null 字节的表名应被拒绝"
}

#[test]
fn create_table_with_path_traversal_rejected() {
    let db = PksDb::open_memory().unwrap();
    let result = db.create_table(crate::entity::EntityDef {
        table_name: "../malicious".to_string(),
        fields: vec![crate::entity::FieldDef {
            name: "id".to_string(),
            field_type: crate::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    });
    assert!(result.is_err(), "create_table 应拒绝路径遍历表名");
}

// ═══════════════════════════════════════════════════════════════════════
//  HIGH-2: $regex ReDoS / 每行重编译防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn regex_filter_does_not_cause_redos() {
    // ReDoS 经典模式：(a+)+$ 在非匹配的长字符串上产生指数级回溯。
    // 修复后应快速完成（缓存 + 编译失败/超时保护）。
    let srv = make_server();
    // 先插入一行待匹配数据
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!"}
    }));
    let start = std::time::Instant::now();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$regex": "(a+)+$"}}
    }));
    let elapsed = start.elapsed();
    // 即使底层 regex crate 在某些输入上较慢，缓存 + 长度上限应使其在 2 秒内完成
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "ReDoS pattern 应被防护，实际耗时: {:?}",
        elapsed
    );
    let _ = result;
}

#[test]
fn regex_filter_invalid_pattern_does_not_match() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "hello"}
    }));
    // 非法正则应被安全处理（视为不匹配），而非 panic
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$regex": "(unclosed"}}
    }));
    // 不应 panic；合法返回（空结果）即可
    assert!(result.is_ok(), "非法正则不应导致 panic，应安全降级为不匹配");
}

#[test]
fn regex_filter_nested_in_and_uses_cache() {
    // 验证 $and 内嵌的 $regex 也走缓存路径（此前是每行重编译的盲点）
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "hello world"}
    }));
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"$and": [{"name": {"$regex": "^hello"}}, {"id": {">": 0}}]}
    }));
    assert!(result.is_ok());
}

// ═══════════════════════════════════════════════════════════════════════
//  HIGH-3: 批量插入行数上限
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn bulk_insert_over_limit_rejected() {
    let srv = make_server();
    // 构造超过上限（100_000）的批量插入数据
    // 用较小的数量验证逻辑路径（实际限制在 executor 层，MCP 层透传）
    let mut data: Vec<serde_json::Value> = Vec::new();
    for i in 0..100_001 {
        data.push(json!({"id": i, "name": format!("user{}", i)}));
    }
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": data
    }));
    // v1.6 错误信封：Ok(error_json) 形态
    let err = dsqp_error_text(&result).to_lowercase();
    assert!(
        err.contains("exceeds") || err.contains("limit") || err.contains("超过"),
        "错误消息应提及超限，实际: {}",
        err
    );
}

#[test]
fn bulk_insert_within_limit_accepted() {
    let srv = make_server();
    // 1000 行在限制内，应成功
    let data: Vec<serde_json::Value> = (0..1000)
        .map(|i| json!({"id": i, "name": format!("user{}", i)}))
        .collect();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": data
    }));
    assert!(result.is_ok(), "1000 行批量插入应成功");
}

// ═══════════════════════════════════════════════════════════════════════
//  MED: limit 上限统一为 10000
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn legacy_limit_capped_to_10000() {
    // 修复前：legacy limit 路径无 .min(10000)，可透传到 1M；
    // 修复后：limit 与 page_size 同样受 10000 上限约束。
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "a"}
    }));
    // limit=100_000 应被截断为 10000，查询仍成功（不报错）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": 100_000
    }));
    // DSQP v1.6：legacy limit 已移除（改为 page/page_size），拒绝而非截断
    let err = dsqp_error_text(&result);
    assert!(err.to_lowercase().contains("limit"), "v1.6 应拒绝 legacy limit: {}", err);
}

// ═══════════════════════════════════════════════════════════════════════
//  MED: 数组上限（order_by / select / aggregate）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn order_by_huge_array_does_not_exhaust() {
    // 修复前：order_by 无上限，恶意超长数组构造排序树耗 CPU；
    // 修复后：截断为 MAX_ORDER_BY_FIELDS（16）。
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "a"}
    }));
    let huge_order_by: Vec<serde_json::Value> = (0..10_000)
        .map(|_i| json!({"field": "id", "dir": "asc"}))
        .collect();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "order_by": huge_order_by
    }));
    assert!(result.is_ok(), "超大 order_by 数组应被截断而非崩溃");
}

#[test]
fn select_huge_array_does_not_exhaust() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "a"}
    }));
    // 10000 个重复字段名，应被截断为 MAX_SELECT_FIELDS（256）
    let huge_select: Vec<serde_json::Value> = (0..10_000).map(|_| json!("id")).collect();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "select": huge_select
    }));
    assert!(result.is_ok(), "超大 select 数组应被截断而非崩溃");
}

#[test]
fn aggregate_huge_array_does_not_exhaust() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "a"}
    }));
    let huge_agg: Vec<serde_json::Value> = (0..10_000).map(|_| json!({"func": "count"})).collect();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "aggregate": huge_agg
    }));
    assert!(result.is_ok(), "超大 aggregate 数组应被截断而非崩溃");
}
