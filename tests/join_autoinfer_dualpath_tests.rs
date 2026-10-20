#![cfg(feature = "sql-full")]
//! plan66 S3 扩面 · DSQP 自动 JOIN（图路径）双通道差分驱动（join_autoinfer）
//!
//! 背景：`docs/dsqp.md` §3.2/§3.3/§5.7 把"自动 JOIN"列为 DSQP 原生核心能力——
//! 点号 select/filters → `parse_select` 拆多表 `fields` → 执行器
//! `detect_join_tables` → `RelationGraph` BFS 多跳寻路 → Hash/FFX/列式 JOIN。
//! SQL `JOIN` 语法被 translator 明确拒绝交 DataFusion（`pks-sql-compat/src/lib.rs`
//! 测试锚定），即**同一语义两套独立实现**，此前没有任何跨路径对拍。
//!
//! 本驱动：
//! - A 侧 = DSQP 多表 `fields`（executor 自动 JOIN 路径）；
//! - B 侧 = SQL JOIN（DataFusion 路径）；
//! - 期望值 = 夹具数据直接推导（变换推导 oracle，**不 pin 引擎输出**）；
//!   A、B 各自与同一期望比对——单侧红 = 双实现分叉，双侧同红 = 期望/语义缺口。
//!
//! 覆盖：INNER 单跳、主表过滤、目标表过滤（FFX 下推面）、LEFT JOIN 孤儿行、
//! 多跳（users→orders→items）、无关联路径显式报错、一对多行膨胀。
//!
//! 已知缺陷修复（BATCH-106，2026-10-21）：文档承诺的点号 filters
//! （`{"orders.amount": ...}`）此前在执行器 `extract_table_filters` 不被拆分
//! （只认 `{表: {...}}` 或裸字段），主表扫描对未知字段按 SQL 语义判 false →
//! JOIN 静默空集。已在执行器入口归一回多表格式（D6 嵌套 JSON 路径例外），
//! 相关用例（点号过滤 / 点号过滤单独触发 JOIN）作为回归门禁常驻。
//!
//! 运行：cargo test --test join_autoinfer_dualpath_tests --features sql-full

use std::collections::HashMap;

use pks_db::datafusion::{arrow_conv::record_batches_to_rows, PksSessionContext};
use pks_db::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::PksDb;
use serde_json::{json, Value};

// ═══════════════════════════════════════════════════════════════════════════
// 夹具：users(id, name) ← orders(id, user_id, amount) ← items(id, order_id, sku)
// users: 1 alice / 2 bob / 3 carol（carol 无订单）
// orders: 10→1/100, 11→1/250, 12→2/50, 20→9/999（user 9 孤儿）
// items:  100/101→10, 102→11, 103→12, 104→20
// misc: 无关联边（无路径报错用）
// ═══════════════════════════════════════════════════════════════════════════

fn field(name: &str, ty: FieldType, pk: bool) -> FieldDef {
    FieldDef {
        name: name.to_string(),
        field_type: ty,
        primary_key: pk,
        ..Default::default()
    }
}

fn rel(target: &str, key: &str, target_key: &str) -> RelationDef {
    RelationDef {
        target_table: target.to_string(),
        key: key.to_string(),
        target_key: target_key.to_string(),
        access: AccessLevel::Auto,
    }
}

fn entity(table: &str, fields: Vec<FieldDef>, relations: Vec<(&str, RelationDef)>) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields,
        relations: relations.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        ..Default::default()
    }
}

fn scope<T>(f: impl FnOnce() -> T) -> T {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("join-diff")),
        None,
        f,
    )
}

fn insert(db: &PksDb, table: &str, data: Value) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data,
        ..Default::default()
    };
    let resp = scope(|| db.execute(&req));
    assert!(resp.is_ok(), "夹具插入 {table} 失败: {resp:?}");
}

fn setup() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(entity(
        "users",
        vec![field("id", FieldType::I64, true), field("name", FieldType::String, false)],
        vec![("orders", rel("orders", "id", "user_id"))],
    ))
    .expect("create users");
    db.create_table(entity(
        "orders",
        vec![
            field("id", FieldType::I64, true),
            field("user_id", FieldType::I64, false),
            field("amount", FieldType::I64, false),
        ],
        vec![("items", rel("items", "id", "order_id"))],
    ))
    .expect("create orders");
    db.create_table(entity(
        "items",
        vec![
            field("id", FieldType::I64, true),
            field("order_id", FieldType::I64, false),
            field("sku", FieldType::String, false),
        ],
        vec![],
    ))
    .expect("create items");
    db.create_table(entity(
        "misc",
        vec![field("id", FieldType::I64, true), field("note", FieldType::String, false)],
        vec![],
    ))
    .expect("create misc");

    for (id, name) in [(1i64, "alice"), (2, "bob"), (3, "carol")] {
        insert(&db, "users", json!({"id": id, "name": name}));
    }
    for (id, uid, amt) in [(10i64, 1i64, 100i64), (11, 1, 250), (12, 2, 50), (20, 9, 999)] {
        insert(&db, "orders", json!({"id": id, "user_id": uid, "amount": amt}));
    }
    for (id, oid, sku) in [
        (100i64, 10i64, "sku-a"),
        (101, 10, "sku-b"),
        (102, 11, "sku-c"),
        (103, 12, "sku-d"),
        (104, 20, "sku-e"),
    ] {
        insert(&db, "items", json!({"id": id, "order_id": oid, "sku": sku}));
    }
    insert(&db, "misc", json!({"id": 1, "note": "n1"}));
    db
}

// ═══════════════════════════════════════════════════════════════════════════
// 执行与归一
// ═══════════════════════════════════════════════════════════════════════════

fn exec_dsqp(db: &PksDb, req: &DsqpRequest) -> Result<DsqpResponse, String> {
    scope(|| db.execute(req).map_err(|e| e.to_string()))
}

fn exec_df(db: &PksDb, sql: &str) -> Result<Vec<Value>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let ctx = PksSessionContext::new(db);
    rt.block_on(async { ctx.sql(sql).await })
        .map(|batches| record_batches_to_rows(&batches))
        .map_err(|e| e.to_string())
}

fn render(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 {
                    format!("{}", f as i64)
                } else {
                    format!("{f}")
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn norm(rows: Vec<Vec<Value>>) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = rows
        .into_iter()
        .map(|row| row.into_iter().map(|v| render(&v)).collect())
        .collect();
    out.sort();
    out
}

fn a_rows(resp: &DsqpResponse, keys: &[&str]) -> Vec<Vec<Value>> {
    resp.data
        .iter()
        .map(|row| keys.iter().map(|k| row.get(*k).cloned().unwrap_or(Value::Null)).collect())
        .collect()
}

fn b_rows(rows: &[Value], keys: &[&str]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|row| keys.iter().map(|k| row.get(*k).cloned().unwrap_or(Value::Null)).collect())
        .collect()
}

fn fields_map(pairs: &[(&str, &[&str])]) -> HashMap<String, Vec<String>> {
    pairs
        .iter()
        .map(|(t, cols)| (t.to_string(), cols.iter().map(|c| c.to_string()).collect()))
        .collect()
}

fn expected(rows: Vec<Vec<Value>>) -> Vec<Vec<String>> {
    norm(rows)
}

// ═══════════════════════════════════════════════════════════════════════════
// 不变量组
// ═══════════════════════════════════════════════════════════════════════════

/// INNER 单跳 + 一对多行膨胀：alice 两行、bob 一行，carol 无订单不出现。
#[test]
fn join_inner_single_hop_matches_expected_and_df() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("orders", &["id", "amount"])]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP 自动 JOIN 失败");
    let a = norm(a_rows(&resp, &["name", "orders.id", "orders.amount"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname, o.id AS oid, o.amount AS amt \
             FROM users u JOIN orders o ON u.id = o.user_id",
        )
        .expect("DF JOIN 失败"),
        &["uname", "oid", "amt"],
    ));
    let exp = expected(vec![
        vec![json!("alice"), json!(10), json!(100)],
        vec![json!("alice"), json!(11), json!(250)],
        vec![json!("bob"), json!(12), json!(50)],
    ]);
    assert_eq!(a.len(), 3, "一对多膨胀行数应为 3（alice×2 + bob×1）: {a:?}");
    assert_eq!(a, exp, "A(DSQP 图 JOIN) 与构造期望失配");
    assert_eq!(b, exp, "B(DataFusion JOIN) 与构造期望失配");
}

/// 主表过滤（多表 filters 格式：`{主表: {列: 条件}}`）。
#[test]
fn join_with_main_table_filter() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("orders", &["id", "amount"])]),
        filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP 自动 JOIN 失败");
    let a = norm(a_rows(&resp, &["name", "orders.id", "orders.amount"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname, o.id AS oid, o.amount AS amt \
             FROM users u JOIN orders o ON u.id = o.user_id WHERE u.id = 1",
        )
        .expect("DF JOIN 失败"),
        &["uname", "oid", "amt"],
    ));
    let exp = expected(vec![
        vec![json!("alice"), json!(10), json!(100)],
        vec![json!("alice"), json!(11), json!(250)],
    ]);
    assert_eq!(a, exp, "A 主表过滤失配");
    assert_eq!(b, exp, "B 主表过滤失配");
}

/// 目标表过滤（FFX 目标谓词下推面；执行器原生多表 filters 格式）。
#[test]
fn join_with_target_table_filter_multi_table_format() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("orders", &["id", "amount"])]),
        filters: HashMap::from([("orders".to_string(), json!({"amount": {"$gte": 100}}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP 自动 JOIN 失败");
    let a = norm(a_rows(&resp, &["name", "orders.id", "orders.amount"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname, o.id AS oid, o.amount AS amt \
             FROM users u JOIN orders o ON u.id = o.user_id WHERE o.amount >= 100",
        )
        .expect("DF JOIN 失败"),
        &["uname", "oid", "amt"],
    ));
    let exp = expected(vec![
        vec![json!("alice"), json!(10), json!(100)],
        vec![json!("alice"), json!(11), json!(250)],
    ]);
    assert_eq!(a, exp, "A 目标表过滤失配（FFX 下推）");
    assert_eq!(b, exp, "B 目标表过滤失配");
}

/// 文档 §3.3 承诺的点号 filters（`{"orders.amount": ...}`）。
///
/// BATCH-106（已修）：此前 MCP 层产出的点号键在执行器 `extract_table_filters`
/// 不被拆分，主表扫描对未知字段按 SQL 语义判 false → JOIN 静默空集。修复后
/// 执行器把点号键归一回多表格式（D6 嵌套 JSON 路径例外），本用例是该契约的
/// 回归门禁。
#[test]
fn join_with_dotted_target_filter_documented_format() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("orders", &["id", "amount"])]),
        filters: HashMap::from([("orders.amount".to_string(), json!({"$gte": 100}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP 自动 JOIN 失败");
    let a = norm(a_rows(&resp, &["name", "orders.id", "orders.amount"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname, o.id AS oid, o.amount AS amt \
             FROM users u JOIN orders o ON u.id = o.user_id WHERE o.amount >= 100",
        )
        .expect("DF JOIN 失败"),
        &["uname", "oid", "amt"],
    ));
    let exp = expected(vec![
        vec![json!("alice"), json!(10), json!(100)],
        vec![json!("alice"), json!(11), json!(250)],
    ]);
    assert_eq!(a, exp, "点号 filters 应生效（文档 §3.3）");
    assert_eq!(b, exp, "B 侧对照失配");
}

/// 点号 filters 单独触发 JOIN：select 只投影主表字段，过滤挂在关联表上。
/// 语义 = 关联表条件过滤主表（JOIN 后一对多行膨胀，文档 §3.2 已声明）。
#[test]
fn join_triggered_by_dotted_filter_without_target_projection() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"])]),
        filters: HashMap::from([("orders.amount".to_string(), json!({"$gte": 100}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP 点号过滤触发 JOIN 失败");
    let a = norm(a_rows(&resp, &["name"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname FROM users u JOIN orders o ON u.id = o.user_id \
             WHERE o.amount >= 100",
        )
        .expect("DF JOIN 失败"),
        &["uname"],
    ));
    let exp = expected(vec![vec![json!("alice")], vec![json!("alice")]]);
    assert_eq!(a, exp, "点号过滤应触发 JOIN（alice×2，carol/bob 不出现）: {a:?}");
    assert_eq!(b, exp, "B 侧对照失配");
}

/// LEFT JOIN：主表孤儿订单（user_id=9 无对应用户）保留，目标列 NULL。
#[test]
fn join_left_keeps_orphan_row_with_null_target() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "orders".to_string(),
        fields: fields_map(&[("orders", &["id", "amount"]), ("users", &["name"])]),
        join_type: Some("left".to_string()),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP LEFT JOIN 失败");
    let a = norm(a_rows(&resp, &["id", "amount", "users.name"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT o.id AS oid, o.amount AS amt, u.name AS uname \
             FROM orders o LEFT JOIN users u ON o.user_id = u.id",
        )
        .expect("DF LEFT JOIN 失败"),
        &["oid", "amt", "uname"],
    ));
    let exp = expected(vec![
        vec![json!(10), json!(100), json!("alice")],
        vec![json!(11), json!(250), json!("alice")],
        vec![json!(12), json!(50), json!("bob")],
        vec![json!(20), json!(999), Value::Null],
    ]);
    assert_eq!(a, exp, "A LEFT JOIN（孤儿行 + NULL 目标列）失配");
    assert_eq!(b, exp, "B LEFT JOIN 失配");
}

/// 多跳 JOIN：users → orders → items（B 侧用两次 SQL JOIN 等价表达）。
#[test]
fn join_multi_hop_two_levels() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("items", &["sku"])]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP 多跳 JOIN 失败");
    let a = norm(a_rows(&resp, &["name", "items.sku"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname, i.sku AS sku \
             FROM users u JOIN orders o ON u.id = o.user_id \
             JOIN items i ON o.id = i.order_id",
        )
        .expect("DF 多跳 JOIN 失败"),
        &["uname", "sku"],
    ));
    let exp = expected(vec![
        vec![json!("alice"), json!("sku-a")],
        vec![json!("alice"), json!("sku-b")],
        vec![json!("alice"), json!("sku-c")],
        vec![json!("bob"), json!("sku-d")],
    ]);
    assert_eq!(a, exp, "A 多跳 JOIN 失配");
    assert_eq!(b, exp, "B 多跳 JOIN 失配");
}

/// 无关联路径：显式报错（不静默返回空集/全表）。
#[test]
fn join_without_relation_path_errors() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("misc", &["note"])]),
        ..Default::default()
    };
    let err = exec_dsqp(&db, &req).expect_err("无关联路径应报错");
    assert!(
        err.contains("no association path"),
        "错误信息应包含 no association path，实际: {err}"
    );
}

/// BATCH-106 边界：点号过滤在 DELETE 上 fail-closed（跨表条件不可表达 →
/// 显式拒绝，而不是静默零删或全表删）。归一化后主表过滤为空，命中
/// delete.rs 的"filters provided but no matching conditions parsed"护栏。
#[test]
fn delete_with_dotted_filter_fails_closed() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".to_string(),
        filters: HashMap::from([("orders.amount".to_string(), json!({"$gte": 100}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DELETE 请求不应 panic");
    assert_eq!(resp.status, "error", "点号过滤 DELETE 应拒绝: {resp:?}");
    assert!(
        resp.error.unwrap_or_default().contains("no matching conditions parsed"),
        "应命中空过滤护栏"
    );
    let left = exec_dsqp(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            ..Default::default()
        },
    )
    .expect("复核 SELECT 失败");
    assert_eq!(left.data.len(), 3, "拒绝删除后 users 应保持 3 行");
}

/// BATCH-106 边界：点号过滤在 UPDATE 上同样 fail-closed（update_main 全表保护）。
#[test]
fn update_with_dotted_filter_fails_closed() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        data: json!({"name": "mutated"}),
        filters: HashMap::from([("orders.amount".to_string(), json!({"$gte": 100}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("UPDATE 请求不应 panic");
    assert_eq!(resp.status, "error", "点号过滤 UPDATE 应拒绝: {resp:?}");
    let rows = exec_dsqp(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
            fields: fields_map(&[("users", &["name"])]),
            ..Default::default()
        },
    )
    .expect("复核 SELECT 失败");
    assert_eq!(rows.data.len(), 1);
    assert_eq!(rows.data[0].get("name"), Some(&json!("alice")), "拒绝更新后数据不得变更");
}
