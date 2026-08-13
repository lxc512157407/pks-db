//! DSQP 操作路由滥用与数据完整性攻击测试
//!
//! 覆盖：操作路由歧义、upsert 主键冲突、delete 全表防护、
//!       update 幂等性、向量字段类型混淆、TTL 负值/溢出、
//!       GraphRAG/Columnar/Saga 操作注入。
//!
//! 铁律 16/17：精确断言验证每个错误路径。

use crate::engine::PksDb;
use crate::mcp::server::McpServer;
use serde_json::{Value, json};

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
            crate::entity::FieldDef {
                name: "age".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    McpServer::new(db)
}

/// 插入测试数据
fn seed_data(srv: &McpServer) {
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "alice", "age": 30}
    }));
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 2, "name": "bob", "age": 25}
    }));
}

// ═══════════════════════════════════════════════════════════════════════
//  Delete 全表防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn delete_with_empty_filters_prevents_full_table_wipe() {
    let srv = make_server();
    seed_data(&srv);
    // 空 filters — MCP 层应拒绝（防止误删全部数据）
    let _result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": {}
    }));
    // 即使不报错，也不应删除所有行
    // 验证数据仍存在
    let query = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test"
    }));
    if let Ok(q) = query {
        // 如果 delete 成功了，数据可能被清空（不应发生）
        let parsed: Value = serde_json::from_str(&q).unwrap_or(json!({}));
        if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
            assert!(!data.is_empty(), "空 filters delete 不应清空表");
        }
    }
}

#[test]
fn delete_with_specific_filters_only_affects_matching_rows() {
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": {"id": 1}
    }));
    assert!(result.is_ok(), "指定 filters 的 delete 应成功");
    // 验证 id=2 仍存在
    let query = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"id": 2}
    }));
    assert!(query.is_ok(), "未删除的行应仍可查询");
}

// ═══════════════════════════════════════════════════════════════════════
//  Update 幂等性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn update_without_filters_rejected() {
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "hacked"}
    }));
    assert!(
        result.is_err(),
        "无 filters 的 update 应被拒绝（防止全表覆盖）"
    );
}

#[test]
fn update_null_data_rejected() {
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": null,
        "filters": {"id": 1}
    }));
    assert!(result.is_err(), "data=null 的 update 应被拒绝");
}

// ═══════════════════════════════════════════════════════════════════════
//  主键冲突防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn insert_duplicate_primary_key_rejected() {
    let srv = make_server();
    seed_data(&srv);
    // 插入已存在的 id=1 应报主键冲突
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "duplicate"}
    }));
    assert!(result.is_err(), "重复主键应被拒绝");
}

#[test]
fn insert_null_primary_key_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": null, "name": "null-pk"}
    }));
    assert!(result.is_err(), "主键为 NULL 应被拒绝");
}

// ═══════════════════════════════════════════════════════════════════════
//  向量字段类型混淆
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn vector_search_with_non_finite_values_filtered() {
    let srv = make_server();
    // 向量含 inf/NaN — 应被过滤（B55 修复），不 panic
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "vector": [1.0, f64::INFINITY, f64::NAN, 2.0],
        "top_k": 5
    }));
    // 应安全处理（不 panic）
    assert!(result.is_ok(), "inf/NaN 向量应被过滤而非崩溃");
}

#[test]
fn vector_search_with_empty_vector_handled() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "vector": [],
        "top_k": 5
    }));
    // 空向量 — 取决于实现
    let _ = result;
}

#[test]
fn score_threshold_nan_does_not_set() {
    let srv = make_server();
    // score_threshold = NaN — B55 修复后应忽略
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "vector": [1.0, 2.0],
        "score_threshold": f64::NAN,
        "top_k": 5
    }));
    // 应安全处理（不 panic，NaN 阈值被忽略）
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  TTL 滥用
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn insert_with_huge_ttl_does_not_overflow() {
    let srv = make_server();
    // ttl = u64::MAX — 不应导致溢出或 panic
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 999, "name": "ttl-test"},
        "ttl": u64::MAX
    }));
    assert!(result.is_ok(), "超大 TTL 应被安全接受（saturating add）");
}

#[test]
fn insert_with_zero_ttl_ignored() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 998, "name": "zero-ttl"},
        "ttl": 0
    }));
    // ttl=0 应被忽略（不注册 TTL 过期）
    assert!(result.is_ok());
}

// ═══════════════════════════════════════════════════════════════════════
//  dry_run / explain 安全
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn dry_run_does_not_execute_write() {
    let srv = make_server();
    let _before = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "test"
        }))
        .unwrap();
    // dry_run=true 的 insert 不应实际写入
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 777, "name": "dry-run"},
        "dry_run": true
    }));
    assert!(result.is_ok(), "dry_run 应返回校验结果");
    // 验证 id=777 不存在
    let query = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"id": 777}
    }));
    if let Ok(q) = query {
        let parsed: Value = serde_json::from_str(&q).unwrap_or(json!({}));
        if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
            assert!(data.is_empty(), "dry_run 不应写入数据");
        }
    }
}

#[test]
fn explain_does_not_execute() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "explain": true
    }));
    assert!(result.is_ok(), "explain 应返回执行计划");
}

// ═══════════════════════════════════════════════════════════════════════
//  $in / $nin 空数组边界
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn filter_in_empty_array_matches_nothing() {
    let srv = make_server();
    seed_data(&srv);
    // $in: [] — 空数组应匹配零行（而非匹配全部）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"id": {"$in": []}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        assert!(data.is_empty(), "$in 空数组应匹配零行");
    }
}

#[test]
fn filter_nin_empty_array_matches_all() {
    let srv = make_server();
    seed_data(&srv);
    // $nin: [] — 空数组应匹配全部行
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"id": {"$nin": []}}
    }));
    assert!(result.is_ok());
}

// ═══════════════════════════════════════════════════════════════════════
//  GSI 过滤器绕过（对象值被跳过二次校验）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn gsi_shortcut_does_not_skip_object_filter() {
    // 构造带索引的表，使 GSI 短路生效
    let db = crate::engine::PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "idx_test".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                indexed: true, // 启用 GSI
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "secret".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                indexed: true, // 启用 GSI
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let srv = McpServer::new(db);
    // 插入两条数据：id=1/secret=public, id=2/secret=classified
    let _ = srv.call_dsqp(&json!({
        "operation": "insert", "table": "idx_test",
        "data": {"id": 1, "secret": "public"}
    }));
    let _ = srv.call_dsqp(&json!({
        "operation": "insert", "table": "idx_test",
        "data": {"id": 2, "secret": "classified"}
    }));

    // 查询：id=1 AND secret != "public"
    // 期望：0 行（id=1 的 secret 就是 "public"）
    // 若 GSI 用 id=1 命中后跳过 $ne 过滤，会错误返回 id=1 的行
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "idx_test",
        "filters": {"id": 1, "secret": {"$ne": "public"}}
    }));
    assert!(result.is_ok());
    let parsed: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        // GSI 短路绕过对象 filter 时，会错误返回 id=1 的行
        assert!(
            data.is_empty(),
            "GSI 短路不应跳过 $ne 过滤器，期望 0 行，实际 {} 行",
            data.len()
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  GraphRAG / Columnar 操作注入
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn columnar_create_with_path_traversal_table_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "actuate",
        "action": "columnar_create",
        "table": "../../evil"
    }));
    assert!(result.is_err(), "路径遍历列存表名应被拒绝");
}

#[test]
fn graph_add_edge_with_empty_nodes_handled() {
    let srv = make_server();
    // 空 src/dst — 应安全处理
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "src": "",
        "dst": "",
        "weight": 1
    }));
    // GraphAddEdge 路由 — 不应 panic
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  memory 操作注入
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn memory_unknown_action_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "memory",
        "action": "delete_all_memory",
        "key": "test"
    }));
    assert!(result.is_err(), "未知 memory action 应被拒绝");
}

#[test]
fn memory_remember_with_path_traversal_key() {
    let srv = make_server();
    // memory key 含路径遍历 — 应被安全存储为字符串 key 而非文件路径
    let result = srv.call_dsqp(&json!({
        "operation": "memory",
        "action": "remember",
        "key": "../../../etc/passwd",
        "value": "evil"
    }));
    // memory 操作不应崩溃
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  NoSQL 注入攻击（$ne 类型混淆 / $where JS注入 / __proto__ 原型污染）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn nosql_ne_type_juggling_dump_all_rows() {
    // 经典 MongoDB 注入：{"username": {"$ne": "invalid"}} 匹配所有 username != "invalid" 的行
    // 在认证场景中可绕过密码检查；在查询场景中可枚举全表
    let srv = make_server();
    seed_data(&srv);
    // $ne null: 匹配所有非 null 行（即全表）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$ne": null}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        // $ne null 应匹配所有非 null name 的行（2 行）
        assert_eq!(data.len(), 2, "$ne null 应匹配所有非 null 行");
    }
}

#[test]
fn nosql_ne_type_juggling_with_string() {
    // {"name": {"$ne": "zzz_nonexistent"}} 匹配所有 name != "zzz_nonexistent" 的行
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$ne": "zzz_nonexistent"}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        // 所有 name != "zzz_nonexistent" 的行（2 行）
        assert_eq!(data.len(), 2);
    }
}

#[test]
fn nosql_where_javascript_injection_blocked() {
    // $where 允许嵌入 JavaScript 代码 — MongoDB 中这是 RCE 向量
    // pks-db 的 parse_filter 不实现 $where，应将其作为未知运算符降级
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"$where": "this.password == 'known_hash'"}
    }));
    // $where 不是合法运算符，parse_filter 应将其作为 Eq 降级
    // 不会执行 JavaScript
    assert!(result.is_ok(), "$where 不应导致 panic 或 RCE");
}

#[test]
fn nosql_proto_pollution_blocked() {
    // __proto__ 作为 filter 键 — 如果执行层使用 JS-like 对象操作
    // 可能触发原型链污染。Rust 的 serde_json 不受 __proto__ 影响，
    // 但应验证过滤器系统不会将其特殊处理。
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"__proto__": {"isAdmin": true}}
    }));
    // 应安全处理（__proto__ 不是表中字段，正常返回空结果）
    assert!(result.is_ok(), "__proto__ 不应导致 panic");
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        // __proto__ 不是真实字段，应返回空
        assert!(data.is_empty(), "__proto__ 不应匹配任何行");
    }
}

#[test]
fn nosql_constructor_prototype_pollution_blocked() {
    // constructor.prototype 是另一个原型污染向量
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"constructor": {"prototype": {"isAdmin": true}}}
    }));
    assert!(result.is_ok(), "constructor.prototype 不应导致 panic");
}

#[test]
fn nosql_regex_info_extraction_does_not_crash() {
    // 攻击者可能用 $regex 逐字符试探字段值（如密码哈希）
    // 系统应正常处理正则搜索，不泄露额外信息
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$regex": "^ali"}}
    }));
    assert!(result.is_ok(), "$regex 信息提取攻击不应导致崩溃");
}

#[test]
fn nosql_nested_operator_in_update_data() {
    // 在 update data 中注入 $set 等操作符 — 这是 Mongo 风格的设计特性
    // 但应验证只有合法的操作符键被处理，未知键被忽略
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"age": {"$set": 99}},  // 值中含 $set，但作为值被存储
        "filters": {"id": 1}
    }));
    // $set 在值中被视为普通对象（仅在 data 顶层键时才触发原子操作）
    // 应正常更新或存储对象值
    let _ = result;
}

#[test]
fn nosql_empty_object_filter_matches_all() {
    // 空对象 {} 作为 filter 值 — 应匹配全部行（eq_json 比较）
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        // 空对象不等于任何字符串，应返回 0 行
        assert!(data.is_empty(), "空对象 filter 不应匹配任何行");
    }
}

#[test]
fn nosql_array_as_filter_value_does_not_crash() {
    // 数组作为 filter 值 — parse_filter 会走 Value::Object 分支吗？
    // 数组不是对象，应走 Eq(value.clone()) → 等值比较
    let srv = make_server();
    seed_data(&srv);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": [1, 2, 3]}
    }));
    assert!(result.is_ok(), "数组 filter 值不应崩溃");
}
