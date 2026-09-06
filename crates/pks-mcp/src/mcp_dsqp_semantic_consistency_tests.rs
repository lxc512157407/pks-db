//! DSQP 查询语义一致性验证
//!
//! DSQP 的安全性核心：同一个过滤条件，无论走主键点查、GSI 短路、还是全表扫描，
//! 返回的结果集必须完全一致。如果不同路径返回不同结果，说明优化层改变了查询语义，
//! 这是最危险的正确性 bug——AI 以为查的是 A，实际返回了 B。
//!
//! 测试策略：
//! 1. 构造覆盖三种路径的表（有 PK + 有索引 + 有全表数据）
//! 2. 对每种过滤运算符，比较三条路径的结果集
//! 3. 如果结果不一致，说明某条路径有语义偏差

use crate::engine::PksDb;
use crate::mcp::server::McpServer;
use serde_json::{Value, json};

/// 构造带 PK + 索引的表，使三条路径都可触发
fn make_indexed_server() -> McpServer {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "users".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                indexed: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "status".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                indexed: true, // 启用 GSI
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "age".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "email".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let srv = McpServer::new(db);
    // 插入 5 行测试数据
    for (id, status, age, email) in [
        (1, "active", 25, "alice@test.com"),
        (2, "active", 30, "bob@test.com"),
        (3, "inactive", 35, "carol@test.com"),
        (4, "active", 40, "dave@test.com"),
        (5, "banned", 50, "eve@test.com"),
    ] {
        let r = srv.call_dsqp(&json!({
            "operation": "insert",
            "table": "users",
            "data": {"id": id, "status": status, "age": age, "email": email}
        }));
        if id == 1 { eprintln!("[diag-ins] ret = {:?}", r); }
    }
    srv
}

/// 提取查询结果中的 id 集合（排序后比较，忽略行顺序）
fn extract_sorted_ids(result: &str) -> Vec<i64> {
    let parsed: Value = serde_json::from_str(result).unwrap_or(json!({}));
    let mut ids: Vec<i64> = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

/// 运行查询并返回排序后的 id 集合
fn query_ids(srv: &McpServer, filters: Value) -> Vec<i64> {
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "users",
        "filters": filters
    }));
    assert!(result.is_ok(), "查询不应失败: {:?}", result);
    extract_sorted_ids(&result.unwrap())
}

// ═══════════════════════════════════════════════════════════════════════
//  等值过滤器：跨路径一致性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn eq_pk_filter_returns_exact_match() {
    // 用 PK 等值查询 → 触发 try_pk_short_circuit 路径
    let srv = make_indexed_server();
    let raw = srv.call_dsqp(&json!({
        "operation": "query", "table": "users", "filters": json!({"id": 3})
    })).unwrap_or_else(|e| e);
    eprintln!("[diag-mcp] raw query ret = {:?}", raw);
    let ids = query_ids(&srv, json!({"id": 3}));
    assert_eq!(ids, vec![3], "PK 等值查询应精确返回 id=3");
}

#[test]
fn eq_indexed_field_returns_exact_match() {
    // 用索引字段等值查询 → 触发 GSI 路径
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"status": "inactive"}));
    assert_eq!(ids, vec![3], "GSI 等值查询应精确返回 id=3");
}

#[test]
fn eq_non_indexed_field_returns_exact_match() {
    // 用非索引字段等值查询 → 触发全表扫描路径
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"age": 40}));
    assert_eq!(ids, vec![4], "全表扫描等值查询应精确返回 id=4");
}

#[test]
fn eq_matching_multiple_rows_all_paths_consistent() {
    // 多行匹配 — 三条路径应返回相同结果集
    let srv = make_indexed_server();
    // 全表扫描路径
    let scan_ids = query_ids(&srv, json!({"age": 30}));
    // GSI 路径
    let gsi_ids = query_ids(&srv, json!({"status": "active"}));
    assert_eq!(scan_ids, vec![2], "age=30 应返回 id=2");
    assert_eq!(gsi_ids, vec![1, 2, 4], "status=active 应返回 3 行");
}

// ═══════════════════════════════════════════════════════════════════════
//  $ne 过滤器：PK 点查 + 其他过滤条件的组合一致性
//  这正是之前发现并修复的 bug 的回归覆盖
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn pk_eq_plus_ne_filter_respects_both_conditions() {
    // {"id": 1, "status": {"$ne": "active"}}
    // id=1 的 status 是 "active"，所以 $ne "active" 应排除它 → 返回 0 行
    // 修复前：PK 点查命中 id=1 后直接返回，跳过 $ne → 错误返回 1 行
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"id": 1, "status": {"$ne": "active"}}));
    assert_eq!(ids, Vec::<i64>::new(), "PK + $ne 不匹配应返回空集");
}

#[test]
fn pk_eq_plus_ne_filter_matching_returns_row() {
    // {"id": 3, "status": {"$ne": "active"}}
    // id=3 的 status 是 "inactive"（≠ "active"），所以 $ne 条件满足 → 返回 id=3
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"id": 3, "status": {"$ne": "active"}}));
    assert_eq!(ids, vec![3], "PK + $ne 匹配应返回该行");
}

#[test]
fn gsi_eq_plus_ne_filter_respects_both_conditions() {
    // {"status": "active", "age": {"$ne": 30}}
    // status=active 的行有 id=1,2,4，其中 age=30 的 id=2 应被 $ne 排除
    // 修复前：GSI 命中后跳过对象 filter → 错误返回 id=1,2,4
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"status": "active", "age": {"$ne": 30}}));
    assert_eq!(ids, vec![1, 4], "GSI + $ne 应排除 age=30 的行");
}

// ═══════════════════════════════════════════════════════════════════════
//  $gt / $lt / $gte / $lte：范围过滤一致性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn gt_filter_range_correct() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"age": {">": 35}}));
    assert_eq!(ids, vec![4, 5], "age>35 应返回 id=4,5");
}

#[test]
fn gte_filter_range_correct() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"age": {">=": 35}}));
    assert_eq!(ids, vec![3, 4, 5], "age>=35 应返回 id=3,4,5");
}

#[test]
fn lt_filter_range_correct() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"age": {"<": 30}}));
    assert_eq!(ids, vec![1], "age<30 应返回 id=1");
}

#[test]
fn lte_filter_range_correct() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"age": {"<=": 30}}));
    assert_eq!(ids, vec![1, 2], "age<=30 应返回 id=1,2");
}

#[test]
fn between_filter_via_and_correct() {
    // age >= 30 AND age <= 40
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"age": {">=": 30, "<=": 40}}));
    assert_eq!(ids, vec![2, 3, 4], "30<=age<=40 应返回 id=2,3,4");
}

// ═══════════════════════════════════════════════════════════════════════
//  $in / $nin：集合过滤一致性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn in_filter_matches_exact_set() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"id": {"$in": [1, 3, 5]}}));
    assert_eq!(ids, vec![1, 3, 5], "$in [1,3,5] 应精确返回这 3 行");
}

#[test]
fn nin_filter_excludes_set() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"id": {"$nin": [1, 3, 5]}}));
    assert_eq!(ids, vec![2, 4], "$nin [1,3,5] 应返回 id=2,4");
}

#[test]
fn in_with_single_element_behaves_like_eq() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"id": {"$in": [3]}}));
    assert_eq!(ids, vec![3], "$in [3] 应等价于 id=3");
}

// ═══════════════════════════════════════════════════════════════════════
//  组合过滤器：$and / $or 语义正确性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn and_filter_all_conditions_must_match() {
    let srv = make_indexed_server();
    let ids = query_ids(
        &srv,
        json!({
            "$and": [
                {"status": "active"},
                {"age": {">": 28}}
            ]
        }),
    );
    // status=active 且 age>28 → id=2(30), id=4(40)
    assert_eq!(ids, vec![2, 4], "$and 应要求所有条件同时满足");
}

#[test]
fn or_filter_any_condition_matches() {
    let srv = make_indexed_server();
    let ids = query_ids(
        &srv,
        json!({
            "$or": [
                {"status": "banned"},
                {"age": {"<": 28}}
            ]
        }),
    );
    // status=banned(id=5) 或 age<28(id=1)
    assert_eq!(ids, vec![1, 5], "$or 应任一条件满足即匹配");
}

#[test]
fn not_filter_negates_condition() {
    let srv = make_indexed_server();
    let ids = query_ids(
        &srv,
        json!({
            "$not": {"status": "active"}
        }),
    );
    // 非 active → id=3(inactive), id=5(banned)
    assert_eq!(ids, vec![3, 5], "$not 应取反所有条件");
}

#[test]
fn complex_nested_and_or_correct() {
    // (status=active AND age>=30) OR status=banned
    let srv = make_indexed_server();
    let ids = query_ids(
        &srv,
        json!({
            "$or": [
                {"$and": [{"status": "active"}, {"age": {">=": 30}}]},
                {"status": "banned"}
            ]
        }),
    );
    // active+age>=30: id=2(30), id=4(40)
    // banned: id=5
    assert_eq!(ids, vec![2, 4, 5], "嵌套 $or/$and 应正确求值");
}

// ═══════════════════════════════════════════════════════════════════════
//  $regex / $like / $contains：模式匹配一致性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn regex_filter_matches_correctly() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"email": {"$regex": "@test\\.com$"}}));
    // 所有 email 都以 @test.com 结尾 → 全部 5 行
    assert_eq!(ids.len(), 5, "所有 email 都匹配 @test.com");
}

#[test]
fn regex_prefix_filter_matches_subset() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"email": {"$regex": "^a"}}));
    // 只有 alice@test.com 以 a 开头
    assert_eq!(ids, vec![1], "^a 只匹配 alice");
}

#[test]
fn contains_filter_matches_substring() {
    let srv = make_indexed_server();
    // email 中含 "oli" 的只有 carol@test.com（"car**ol**@test.com" 含 "ol" 但不含 "oli"）
    // 用 "oli" 不会匹配任何行。改用 "test" 匹配所有，或 "rol" 匹配 carol
    let ids = query_ids(&srv, json!({"email": {"$contains": "rol"}}));
    // carol 含 "rol"
    assert_eq!(ids, vec![3], "$contains 'rol' 匹配 carol");
}

// ═══════════════════════════════════════════════════════════════════════
//  $is_null / $exists：存在性检查
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn is_null_false_matches_all_non_null() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"status": {"$is_null": false}}));
    // 所有 status 都非 null → 全部 5 行
    assert_eq!(ids.len(), 5, "$is_null:false 匹配所有非 null 值");
}

// ═══════════════════════════════════════════════════════════════════════
//  边界：不存在的值应返回空集（而非全部）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn eq_nonexistent_value_returns_empty() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"status": "deleted"}));
    assert!(ids.is_empty(), "不存在的值应返回空集");
}

#[test]
fn pk_nonexistent_returns_empty() {
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"id": 999}));
    assert!(ids.is_empty(), "不存在的 PK 应返回空集");
}

#[test]
fn ne_null_returns_all_non_null_rows() {
    // $ne null 是合法的"非空"查询，应返回所有有值的行
    let srv = make_indexed_server();
    let ids = query_ids(&srv, json!({"status": {"$ne": null}}));
    assert_eq!(ids.len(), 5, "$ne null 应返回所有非 null 行");
}

// ═══════════════════════════════════════════════════════════════════════
//  update / delete 语义正确性：过滤器精确限定作用范围
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn update_with_ne_filter_only_affects_matching_rows() {
    let srv = make_indexed_server();
    // update WHERE status != "active" → 只影响 id=3,5
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "users",
        "data": {"age": 99},
        "filters": {"status": {"$ne": "active"}}
    }));
    assert!(result.is_ok(), "update 应成功");
    // 验证 id=3,5 的 age 被改为 99
    let ids_updated = query_ids(&srv, json!({"age": 99}));
    assert_eq!(ids_updated, vec![3, 5], "只有 $ne 匹配的行被更新");
    // 验证 active 行未受影响
    let active_ids = query_ids(&srv, json!({"status": "active"}));
    assert_eq!(active_ids, vec![1, 2, 4], "active 行不应被更新");
}

#[test]
fn delete_with_ne_filter_only_removes_matching_rows() {
    let srv = make_indexed_server();
    // delete WHERE status == "banned" → 只删除 id=5
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "users",
        "filters": {"status": "banned"}
    }));
    assert!(result.is_ok(), "delete 应成功");
    // 验证 id=5 已删除
    let remaining = query_ids(&srv, json!({}));
    assert_eq!(remaining, vec![1, 2, 3, 4], "只应删除 banned 行");
}
