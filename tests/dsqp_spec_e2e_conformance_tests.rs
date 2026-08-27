//! DSQP v1.6 协议一致性端到端测试（spec ↔ 实现 对拍）
//!
//! 以 docs/dsqp.md（v1.6，2026-08-25）为规范基准，走 **McpServer::call_dsqp**
//! 全链路（= AI Agent 经 MCP/HTTP 的真实入口：数学运算符翻译、智能路由、
//! 分页翻译、错误通道），逐操作对拍 spec 要求的 wire 形态与响应契约。
//!
//! 断言只锚定 spec 明文要求；失败项 = spec↔实现差异，进入上线前差异矩阵。
//!
//! 运行：cargo test --test dsqp_spec_e2e_conformance_tests -- --test-threads=2

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_db::PksDb;
use serde_json::{json, Value};

fn exec_admin<R>(db: &PksDb, f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("dsqp-e2e")), None, f)
}

/// 建库 + users 表（id/name/age/city/status）+ orders 表（order_id/user_id/amount/status）
fn setup() -> McpServer {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    exec_admin(server.db(), || {
        let r = server
            .call_dsqp(&json!({
                "operation": "admin",
                "action": "create_table",
                "table_name": "users",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "name", "field_type": "string"},
                    {"name": "age", "field_type": "i64"},
                    {"name": "city", "field_type": "string"},
                    {"name": "status", "field_type": "string"}
                ]
            }))
            .expect("create users 应成功");
        assert!(r.contains("success") || r.contains("ok"), "users 建表响应: {r}");
        let r = server
            .call_dsqp(&json!({
                "operation": "admin",
                "action": "create_table",
                "table_name": "orders",
                "fields": [
                    {"name": "order_id", "field_type": "i64", "primary_key": true},
                    {"name": "user_id", "field_type": "i64"},
                    {"name": "amount", "field_type": "f64"},
                    {"name": "status", "field_type": "string"}
                ]
            }))
            .expect("create orders 应成功");
        assert!(r.contains("success") || r.contains("ok"), "orders 建表响应: {r}");
    });
    server
}

/// 插入固定数据集（3 用户 + 4 订单）
fn seed(server: &McpServer) {
    exec_admin(server.db(), || {
        for u in [
            json!({"id": 1, "name": "张三", "age": 25, "city": "北京", "status": "active"}),
            json!({"id": 2, "name": "李四", "age": 30, "city": "上海", "status": "active"}),
            json!({"id": 3, "name": "王五", "age": 35, "city": "北京", "status": "inactive"}),
        ] {
            let r = server
                .call_dsqp(&json!({"operation": "insert", "table": "users", "data": u}))
                .expect("seed user insert");
            let v: Value = serde_json::from_str(&r).unwrap();
            assert_eq!(v["status"], "success", "seed user 响应: {r}");
        }
        for o in [
            json!({"order_id": 101, "user_id": 1, "amount": 100.0, "status": "completed"}),
            json!({"order_id": 102, "user_id": 1, "amount": 250.5, "status": "pending"}),
            json!({"order_id": 103, "user_id": 2, "amount": 80.0, "status": "completed"}),
            json!({"order_id": 104, "user_id": 2, "amount": 999.0, "status": "shipped"}),
        ] {
            let r = server
                .call_dsqp(&json!({"operation": "insert", "table": "orders", "data": o}))
                .expect("seed order insert");
            let v: Value = serde_json::from_str(&r).unwrap();
            assert_eq!(v["status"], "success", "seed order 响应: {r}");
        }
    });
}

fn call(server: &McpServer, args: Value) -> Value {
    let r = exec_admin(server.db(), || server.call_dsqp(&args));
    match r {
        Ok(text) => serde_json::from_str(&text)
            .unwrap_or_else(|e| json!({"_parse_error": e.to_string(), "_raw": text})),
        Err(e) => json!({"_call_err": e}),
    }
}

// ══════════════════════════════════════════════════════════════════
//  query：基础查询 / 数学运算符 / select 投影
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_query_basic_and_math_operators() {
    let server = setup();
    seed(&server);

    // 全表：spec 默认返回所有字段；total = 符合条件总行数
    let v = call(
        &server,
        json!({"operation": "query", "table": "users"}),
    );
    assert_eq!(v["status"], "success", "全表查询响应: {v}");
    assert_eq!(v["total"], 3, "total 应为符合条件总行数");
    assert_eq!(v["data"].as_array().map(|a| a.len()), Some(3));

    // 数学运算符简写等值（spec §3.3 简写 {"age": 25} ≡ {"=": 25}）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "filters": {"age": 25}}),
    );
    assert_eq!(v["total"], 1, "等值简写过滤: {v}");

    // spec §3.3 数学符号 {">": 20}
    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "filters": {"age": {">": 26}}}),
    );
    assert_eq!(v["total"], 2, "数学符号 > 过滤应命中李四/王五: {v}");

    // spec §3.3 组合 AND（顶层默认 AND）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "filters": {"age": {">": 20}, "city": "北京"}}),
    );
    assert_eq!(v["total"], 2, "AND 组合: {v}");

    // $or（spec §3.3 逻辑组合）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "filters": {"$or": [{"age": {">": 34}}, {"city": "上海"}]}}),
    );
    assert_eq!(v["total"], 2, "$or 组合应命中李四/王五: {v}");

    // $in / $contains（spec §3.3 集合与文本运算符）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "filters": {"city": {"$in": ["北京", "上海"]}}}),
    );
    assert_eq!(v["total"], 3, "$in: {v}");
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "filters": {"name": {"$contains": "张"}}}),
    );
    assert_eq!(v["total"], 1, "$contains: {v}");

    // select 投影（spec §3.2：只返回列出字段）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "select": ["name", "age"], "filters": {"id": 1}}),
    );
    assert_eq!(v["status"], "success");
    let row = &v["data"][0];
    assert!(row.get("name").is_some(), "select 投影缺 name: {v}");
    assert!(row.get("age").is_some(), "select 投影缺 age: {v}");
    assert!(row.get("city").is_none(), "未投影字段不应返回: {v}");
    assert!(row.get("status").is_none(), "未投影字段不应返回: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  query：分页唯一口径 page/page_size + total + has_more（ADR-010）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_pagination_page_pagesize_total_has_more() {
    let server = setup();
    seed(&server);

    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "page": 1, "page_size": 2,
               "order_by": [{"field": "id", "dir": "asc"}]}),
    );
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["total"], 3, "total 不受 page_size 影响（spec §四）: {v}");
    assert_eq!(v["page"], 1, "响应回显 page: {v}");
    assert_eq!(v["page_size"], 2, "响应回显 page_size: {v}");
    assert_eq!(v["has_more"], true, "还有第 3 行: {v}");
    assert_eq!(v["data"].as_array().map(|a| a.len()), Some(2));

    // 翻页 page+1
    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "page": 2, "page_size": 2,
               "order_by": [{"field": "id", "dir": "asc"}]}),
    );
    assert_eq!(v["has_more"], false, "第 2 页只剩 1 行: {v}");
    assert_eq!(v["data"].as_array().map(|a| a.len()), Some(1));
}

// ══════════════════════════════════════════════════════════════════
//  query：distinct 与聚合（spec §2.2 标签查询 / §聚合唯一对象格式 ADR-030）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_distinct_tag_query() {
    let server = setup();
    seed(&server);

    let v = call(
        &server,
        json!({"operation": "query", "table": "orders",
               "select": ["status"], "distinct": true}),
    );
    assert_eq!(v["status"], "success", "{v}");
    let statuses: Vec<&str> = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["status"].as_str())
        .collect();
    assert_eq!(statuses.len(), 3, "distinct 应去重（种子数据 3 个状态值）: {v}");
}

#[test]
fn spec_aggregate_object_form_v16() {
    let server = setup();
    seed(&server);

    // spec v1.6 唯一合法形态：aggregate.aggregates 数组（ADR-030 §聚合操作完整语法）
    let v = call(
        &server,
        json!({"operation": "query", "table": "orders",
               "aggregate": {
                   "aggregates": [
                       {"function": "sum", "field": "amount", "alias": "total_amount"},
                       {"function": "count", "field": "*", "alias": "order_count"}
                   ],
                   "group_by": ["status"]
               },
               "filters": {"status": "completed"}}),
    );
    assert_eq!(
        v["status"], "success",
        "spec 对象多聚合格式应被接受: {v}"
    );

    // 单函数对象格式（快速开始示例形态）：{"function":"count"}
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "aggregate": {"function": "count"}}),
    );
    assert_eq!(
        v["status"], "success",
        "spec 单 count 聚合 {:?}",
        v
    );
    // count 结果可出现在 data[0] 或 total；不强制位置，但不能是 error
    assert!(v.get("error").is_none(), "count 聚合不应报错: {v}");

    // 五函数封闭枚举：avg/min/max（field 必填）
    for func in ["avg", "min", "max"] {
        let v = call(
            &server,
            json!({"operation": "query", "table": "orders",
                   "aggregate": {"function": func, "field": "amount"}}),
        );
        assert_eq!(v["status"], "success", "{func} 聚合: {v}");
    }
}

// ══════════════════════════════════════════════════════════════════
//  insert / upsert / update / delete
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_insert_batch_and_upsert_mode_field() {
    let server = setup();

    // 批量插入（spec §2.1 data 数组）
    let v = call(
        &server,
        json!({"operation": "insert", "table": "users", "data": [
            {"id": 10, "name": "赵六", "age": 28, "city": "深圳", "status": "active"},
            {"id": 11, "name": "钱七", "age": 40, "city": "杭州", "status": "active"}
        ]}),
    );
    assert_eq!(v["status"], "success", "批量插入: {v}");

    // spec §2.1 mode:"upsert"（存在则更新不存在则插入）
    let v = call(
        &server,
        json!({"operation": "insert", "table": "users", "mode": "upsert",
               "data": {"id": 10, "name": "赵六二", "age": 29, "city": "深圳", "status": "active"}}),
    );
    assert_eq!(v["status"], "success", "mode:upsert 请求: {v}");
    let q = call(
        &server,
        json!({"operation": "query", "table": "users", "filters": {"id": 10}}),
    );
    let name = q["data"][0]["name"].as_str().unwrap_or("");
    assert_eq!(
        name, "赵六二",
        "mode:'upsert' 应触发存在则更新（spec §2.1）；实际 name={name} 说明实现未识别 mode 字段"
    );
}

#[test]
fn spec_update_conditional() {
    let server = setup();
    seed(&server);

    // 条件更新（spec §2.3）
    let v = call(
        &server,
        json!({"operation": "update", "table": "users",
               "filters": {"id": 1}, "data": {"age": 26, "city": "北京市"}}),
    );
    assert_eq!(v["status"], "success", "条件更新: {v}");

    let q = call(
        &server,
        json!({"operation": "query", "table": "users", "filters": {"id": 1}}),
    );
    assert_eq!(q["data"][0]["age"], 26, "更新后 age: {q}");
    assert_eq!(q["data"][0]["city"], "北京市", "更新后 city: {q}");

    // 缺 filters 的 update 必须被拒（B54 安全校验，非 spec 强制但实现声明）
    let v = call(
        &server,
        json!({"operation": "update", "table": "users", "data": {"age": 0}}),
    );
    assert!(v.get("_call_err").is_some() || v["status"] == "error",
        "无 filters 的 update 应拒绝: {v}");
}

#[test]
fn spec_delete_conditional_and_error_envelope() {
    let server = setup();
    seed(&server);

    // 条件删除（spec §2.4）
    let v = call(
        &server,
        json!({"operation": "delete", "table": "users", "filters": {"id": 3}}),
    );
    assert_eq!(v["status"], "success", "条件删除: {v}");
    let q = call(
        &server,
        json!({"operation": "query", "table": "users"}),
    );
    assert_eq!(q["total"], 2, "删除后剩 2 行: {q}");

    // 错误通道契约（spec §四 智能错误响应：error/error_code/retryable）
    let v = call(
        &server,
        json!({"operation": "query", "table": "no_such_table_xyz"}),
    );
    let has_error_code = v.get("error_code").is_some()
        && v.get("_call_err").is_none()
        || v.as_str().map(|s| !s.is_empty()).unwrap_or(false);
    // spec 要求结构化 error_code；纯文本 Err(String) 即差异
    assert!(
        v.get("error_code").is_some(),
        "TABLE_NOT_FOUND 应带结构化 error_code（spec §标准错误码体系）; 实际: {v}"
    );
    let _ = has_error_code;
}

#[test]
fn spec_smart_error_suggestion_field_not_found() {
    let server = setup();
    seed(&server);

    // FIELD_NOT_FOUND + suggestion.corrected_query（spec §智能错误响应）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "select": ["name", "nonexistent_col"]}),
    );
    // spec：要么自动推断要么给修正建议；至少不能 success 且返回完整行
    if v["status"] == "success" {
        // 零报错策略允许宽松列名？——若 success，不应静默丢弃 select 语义
        assert!(
            v["data"][0].get("nonexistent_col").is_some()
                || v.get("warnings").is_some(),
            "未知 select 字段被静默忽略且无警告（spec §智能错误响应要求修正建议）: {v}"
        );
    } else {
        assert!(
            v.get("suggestion").is_some() || v.get("error_code").is_some(),
            "错误响应应含 suggestion 或 error_code: {v}"
        );
    }
}

// ══════════════════════════════════════════════════════════════════
//  transact：saga 补偿 + pipeline 编排
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_transact_pipeline_steps() {
    let server = setup();
    seed(&server);

    // pipeline（spec §2.5 Pipeline 工作流）
    let v = call(
        &server,
        json!({"operation": "transact", "mode": "pipeline",
               "steps": [
                   {"name": "查用户", "operation": "query", "table": "users", "filters": {"id": 1}},
                   {"name": "建订单", "operation": "insert", "table": "orders",
                    "data": {"order_id": 201, "user_id": 1, "amount": 55.0, "status": "pending"}}
               ],
               "error_policy": "fail_fast"}),
    );
    assert_eq!(v["status"], "success", "pipeline 执行: {v}");

    // 步骤真的执行了
    let q = call(
        &server,
        json!({"operation": "query", "table": "orders", "filters": {"order_id": 201}}),
    );
    assert_eq!(q["total"], 1, "pipeline 内 insert 应落库: {q}");
}

#[test]
fn spec_transact_saga_steps() {
    let server = setup();
    seed(&server);

    // saga（spec §2.5 Saga 事务）：扣款 + 下单
    let v = call(
        &server,
        json!({"operation": "transact", "mode": "saga",
               "steps": [
                   {"name": "建订单", "operation": "insert", "table": "orders",
                    "data": {"order_id": 301, "user_id": 1, "amount": 100.0, "status": "pending"}},
                   {"name": "改状态", "operation": "update", "table": "orders",
                    "filters": {"order_id": 301}, "data": {"status": "completed"}}
               ],
               "compensations": {},
               "error_policy": "fail_fast"}),
    );
    assert_eq!(v["status"], "success", "saga 执行: {v}");
    let q = call(
        &server,
        json!({"operation": "query", "table": "orders", "filters": {"order_id": 301}}),
    );
    assert_eq!(q["total"], 1, "saga 两步应都生效: {q}");
}

// ══════════════════════════════════════════════════════════════════
//  memory：remember / recall / forget（spec §2.6 / §10.3.14 scope）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_memory_remember_recall_forget() {
    let server = setup();

    // remember（spec 快速开始形态：data.content）
    let v = call(
        &server,
        json!({"operation": "memory", "action": "remember",
               "data": {"content": "用户喜欢用 Python", "importance": 0.8}}),
    );
    assert_eq!(v["status"], "success", "memory remember: {v}");

    // recall（query_text）
    let v = call(
        &server,
        json!({"operation": "memory", "action": "recall",
               "query_text": "用户喜欢什么编程语言", "top_k": 5}),
    );
    assert_eq!(v["status"], "success", "memory recall: {v}");

    // scope=user（§10.3.14）
    let v = call(
        &server,
        json!({"operation": "memory", "action": "remember",
               "key": "preferred_language", "value": "中文", "scope": "user"}),
    );
    assert_eq!(v["status"], "success", "memory remember with scope: {v}");

    // forget
    let v = call(
        &server,
        json!({"operation": "memory", "action": "forget",
               "filters": {"content": {"$contains": "Python"}}}),
    );
    assert_eq!(v["status"], "success", "memory forget: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  watch：start / poll / stop（spec §2.8）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_watch_start_poll_stop() {
    let server = setup();
    seed(&server);

    // start
    let v = call(
        &server,
        json!({"operation": "watch", "action": "start", "table": "orders"}),
    );
    assert_eq!(v["status"], "success", "watch start: {v}");
    let sub = v["data"][0]["subscription_id"]
        .as_u64()
        .or(v["subscription_id"].as_u64());
    assert!(sub.is_some(), "start 应返回 subscription_id（spec §2.8）: {v}");

    // poll（since=0）
    let v = call(
        &server,
        json!({"operation": "watch", "action": "poll",
               "subscription_id": sub.unwrap(), "since": 0}),
    );
    assert_eq!(v["status"], "success", "watch poll: {v}");

    // stop
    let v = call(
        &server,
        json!({"operation": "watch", "action": "stop", "subscription_id": sub.unwrap()}),
    );
    assert_eq!(v["status"], "success", "watch stop: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  graph：add_edge / query_edge / top_nodes（spec §2.7）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_graph_add_edge_query_edge() {
    let server = setup();

    // add_edge（spec §2.7：src/dst/weight 顶层字段）
    let v = call(
        &server,
        json!({"operation": "graph", "action": "add_edge",
               "src": "张三", "dst": "李四", "weight": 1}),
    );
    assert_eq!(v["status"], "success", "graph add_edge: {v}");

    // query_edge
    let v = call(
        &server,
        json!({"operation": "graph", "action": "query_edge",
               "src": "张三", "dst": "李四"}),
    );
    assert_eq!(v["status"], "success", "graph query_edge: {v}");

    // query_degree
    let v = call(
        &server,
        json!({"operation": "graph", "action": "query_degree", "node": "张三"}),
    );
    assert_eq!(v["status"], "success", "graph query_degree: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  actuate（spec §2.9：target/action/params 顶层参数）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_actuate_internal_call_top_level_params() {
    let server = setup();
    seed(&server);

    // target=internal action=call（spec §2.9 调用内部子操作）
    let v = call(
        &server,
        json!({"operation": "actuate", "target": "internal", "action": "call",
               "params": {"operation": "query", "table": "users", "filters": {"id": 1}}}),
    );
    // spec wire 形态必须能执行；若实现要求 data.* 形态则这是协议面断链
    assert!(
        v["status"] == "success",
        "actuate internal call（spec 顶层 params 形态）应成功: {v}"
    );

    // notification 发送（target=notification）
    let v = call(
        &server,
        json!({"operation": "actuate", "target": "notification", "action": "send",
               "params": {"to": "user@example.com", "type": "email",
                          "subject": "订单确认", "body": "您的订单已确认"}}),
    );
    assert!(
        v["status"] == "success" || v.get("error_code").is_some(),
        "notification 要么成功要么结构化拒绝（ACTION_NOT_ALLOWED），不接受解析级失败: {v}"
    );
}

// ══════════════════════════════════════════════════════════════════
//  admin：双通道闸门 + 子动作（spec §2.10）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_admin_list_tables_and_stats() {
    let server = setup();

    let v = call(
        &server,
        json!({"operation": "admin", "action": "list_tables"}),
    );
    assert_eq!(v["status"], "success", "admin list_tables: {v}");

    let v = call(
        &server,
        json!({"operation": "admin", "action": "get_stats"}),
    );
    assert_eq!(v["status"], "success", "admin get_stats: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  v1.6 意图闸门跨层（meta 容器必须从 MCP 层到达执行引擎，spec §10.3.16）
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_intent_gate_meta_why_via_mcp_layer() {
    let server = setup();
    seed(&server);

    // 毁灭性操作（空 filters delete）不带 meta.why → META_WHY_REQUIRED
    let v = call(
        &server,
        json!({"operation": "delete", "table": "users", "filters": {}}),
    );
    let blocked_without_why = v.get("error_code") == Some(&json!("META_WHY_REQUIRED"))
        || v["_call_err"].as_str().map(|s| s.contains("why") || s.contains("META")).unwrap_or(false)
        || v["error"].as_str().map(|s| s.contains("META_WHY_REQUIRED") || s.to_lowercase().contains("intent")).unwrap_or(false);
    assert!(
        blocked_without_why,
        "空 filters 删除缺 meta.why 应被意图闸门拦截（spec §10.3.16 L1）: {v}"
    );

    // 带 meta.why 的同一请求 → 不因缺意图被拦（放行或 pending_confirmation）
    let v = call(
        &server,
        json!({"operation": "delete", "table": "users", "filters": {},
               "meta": {"why": "clean_expired", "note": "清理测试数据"}}),
    );
    let not_meta_blocked = v.get("error_code") != Some(&json!("META_WHY_REQUIRED"));
    assert!(
        not_meta_blocked,
        "带 meta.why 后不应再报 META_WHY_REQUIRED（meta 经 MCP 层丢失则必现此断言失败）: {v}"
    );
}

// ══════════════════════════════════════════════════════════════════
//  v1.5 协议字段：dry_run / explain / trace_id / idempotency_key / ttl
// ══════════════════════════════════════════════════════════════════

#[test]
fn spec_v15_dry_run_and_explain() {
    let server = setup();
    seed(&server);

    // dry_run 只验证不执行（spec §预校验模式）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "select": ["name"],
               "dry_run": true}),
    );
    assert!(
        v.get("valid").is_some() || v["status"] == "success",
        "dry_run 应返回验证结果: {v}"
    );

    // explain 返回执行计划不执行（spec §10.3.1）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users",
               "filters": {"name": {"$contains": "张"}}, "explain": true}),
    );
    assert!(
        v.get("explain").is_some() || v["status"] == "success",
        "explain 应返回计划字段或成功态: {v}"
    );
}

#[test]
fn spec_trace_id_echo_or_autogen() {
    let server = setup();
    seed(&server);

    // 请求携带 trace_id → 响应回显（spec §10.3.11）
    let v = call(
        &server,
        json!({"operation": "query", "table": "users", "trace_id": "abc-123"}),
    );
    assert_eq!(
        v.get("trace_id"), Some(&json!("abc-123")),
        "trace_id 应回显: {v}"
    );

    // 未携带 → 服务端自动生成 UUID（spec §10.3.11 注）
    let v = call(&server, json!({"operation": "query", "table": "users"}));
    let tid = v.get("trace_id").and_then(|t| t.as_str()).unwrap_or("");
    assert!(
        !tid.is_empty(),
        "未携带 trace_id 时服务端应自动生成并回传（spec §10.3.11）: {v}"
    );
}

#[test]
fn spec_idempotency_key_no_double_apply() {
    let server = setup();

    let req = json!({"operation": "insert", "table": "users",
                     "data": {"id": 50, "name": "幂等", "age": 20, "city": "苏州", "status": "active"},
                     "idempotency_key": "order_20260613_user50"});
    let v1 = call(&server, req.clone());
    assert_eq!(v1["status"], "success", "首次幂等插入: {v1}");
    let v2 = call(&server, req);
    // 相同 key 重复请求：直接返回首次结果不重复执行（spec §10.3.12）
    // 允许 success 回放或 DUPLICATE_KEY 结构化报错，但不允许变成别的语义
    let ok_semantics = v2["status"] == "success"
        || v2.get("error_code") == Some(&json!("DUPLICATE_KEY"));
    assert!(
        ok_semantics,
        "同 idempotency_key 重发应为 success 回放或 DUPLICATE_KEY: {v2}"
    );
}

#[test]
fn spec_insert_ttl_accepted() {
    let server = setup();

    let v = call(
        &server,
        json!({"operation": "insert", "table": "sessions_x", "ttl": 1800,
               "data": {"k": "v"}}),
    );
    // 表不存在时按 TABLE_NOT_FOUND 结构化拒绝即可（本条验证 ttl 字段不炸解析）
    assert!(
        v["status"] == "success"
            || v.get("error_code").is_some()
            || v["_call_err"].as_str().is_some(),
        "带 ttl 的 insert 至少要走到表路由层: {v}"
    );
}
