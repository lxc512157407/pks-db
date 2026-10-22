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
//! plan66 S7 扩面组（§"S1 期间发现"清单收口，2026-10-22）：
//! - via 消歧：同源双关系边（不同 join key）via 指定 key 选边；
//! - 同名歧义：主表与目标表同名列的投影归属（前缀限定语义）；
//! - compound OR：主表过滤 `$or` 复合析取（scan_filtered 逻辑算子面）；
//! - join 上聚合：Aggregate + 多表 fields 走 `execute_aggregate_joined_route`
//!   （A60），与 SQL GROUP BY 聚合双通道对拍；
//! - smart-error 契约：dry_run 对未知字段返回 FIELD_NOT_FOUND + relation
//!   path 建议（dispatch_validate.rs 真实契约面）。
//!
//! AccessLevel（auto/explicit/private）**无行为可断言**：RelationGraph/
//! RelationEdge（pks-common/src/entity/graph.rs:20）不消费 access 字段——
//! find_path 寻路不看 access；serde 契约（序列化往返）由 relation.rs 单测
//! 覆盖。若未来 access 参与寻路过滤，此处补行为断言（plan66 登记边界）。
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
use pks_db::protocol::types::{AggregateField, AggregateFunction, AggregateSpec};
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

// ═══════════════════════════════════════════════════════════════════════════
// plan66 S7 扩面组：via 消歧 / 同名歧义 / compound OR / join 上聚合 / smart-error
// ═══════════════════════════════════════════════════════════════════════════

/// via 消歧：orders → users 有两条语义边（buyer=user_id / auditor=audited_by），
/// 不带 via 时 BFS 取其一（首条边），带 via["orders"]="audited_by" 时选审核人边。
/// A=DSQP via 指定边 vs B=SQL JOIN ON 显式同边——两侧与同一构造期望比对。
#[test]
fn s7_via_disambiguation_selects_named_edge() {
    use pks_db::entity::RelationDef;
    let db = PksDb::open_memory().expect("open_memory");
    let mut orders = entity(
        "orders",
        vec![
            field("id", FieldType::I64, true),
            field("user_id", FieldType::I64, false),
            field("audited_by", FieldType::I64, false),
            field("amount", FieldType::I64, false),
        ],
        vec![],
    );
    // 双边：buyer 走 user_id，auditor 走 audited_by（同一目标表 users）
    orders.relations.insert(
        "buyer".into(),
        RelationDef { target_table: "users".into(), key: "user_id".into(), target_key: "id".into(), access: AccessLevel::Auto },
    );
    orders.relations.insert(
        "auditor".into(),
        RelationDef { target_table: "users".into(), key: "audited_by".into(), target_key: "id".into(), access: AccessLevel::Auto },
    );
    db.create_table(entity(
        "users",
        vec![field("id", FieldType::I64, true), field("name", FieldType::String, false)],
        vec![],
    ))
    .expect("create users");
    db.create_table(orders).expect("create orders");
    // users: 1=alice（买家），2=bob（审核人）；订单 10 由 1 下单、2 审核
    insert(&db, "users", json!({"id": 1, "name": "alice"}));
    insert(&db, "users", json!({"id": 2, "name": "bob"}));
    insert(&db, "orders", json!({"id": 10, "user_id": 1, "audited_by": 2, "amount": 100}));

    // via 指定 audited_by 边 → 目标列应取审核人 bob
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "orders".to_string(),
        fields: fields_map(&[("orders", &["id"]), ("users", &["name"])]),
        via: HashMap::from([("orders".to_string(), "audited_by".to_string())]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP via 消歧 JOIN 失败");
    let a = norm(a_rows(&resp, &["id", "users.name"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT o.id AS oid, u.name AS uname FROM orders o JOIN users u ON o.audited_by = u.id",
        )
        .expect("DF JOIN 失败"),
        &["oid", "uname"],
    ));
    let exp = expected(vec![vec![json!(10), json!("bob")]]);
    assert_eq!(a, exp, "via=audited_by 应选审核人边（bob），实际: {a:?}");
    assert_eq!(b, exp, "B 侧对照失配");
}

/// 同名歧义：主表与目标表都有 `name` 列——DSQP 侧目标表列以 `表名.列` 前缀
/// 回带（users.name），主表列裸名回带；不混淆、不丢弃。
#[test]
fn s7_same_name_columns_qualified_not_confused() {
    let db = setup();
    // items 加一列 name 与 users.name 同名：构造表里没有——改用 orders/users
    // 均含 id 同名列验证：投影 users.name + orders.id，id 同名但取值域不同
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["id", "name"]), ("orders", &["id", "amount"])]),
        filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP JOIN 失败");
    // 主表 id 裸名、目标表 id 前缀 orders.id——两列都应存在且不窜值
    let a = norm(a_rows(&resp, &["id", "name", "orders.id", "orders.amount"]));
    let exp = expected(vec![
        vec![json!(1), json!("alice"), json!(10), json!(100)],
        vec![json!(1), json!("alice"), json!(11), json!(250)],
    ]);
    assert_eq!(a, exp, "同名 id 列应前缀限定不窜值: {a:?}");
}

/// compound OR：主表过滤 `$or` 复合析取（id=1 OR id=2）——scan_filtered
/// 逻辑算子面与 SQL OR 双通道同真值。分支内混用裸值与显式 $eq 形态
/// （$eq 修复回归锚：object_ops 映射批此前无 $eq 项，Eq(整对象) 恒
/// false → 静默空集，2026-10-22 修）。
#[test]
fn s7_compound_or_main_filter_matches_sql_or() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"])]),
        filters: HashMap::from([(
            "$or".to_string(),
            json!([
                {"id": {"$eq": 1}},
                {"id": 2}
            ]),
        )]),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP compound OR 失败");
    let a = norm(a_rows(&resp, &["name"]));
    let b = norm(b_rows(
        &exec_df(&db, "SELECT u.name AS uname FROM users u WHERE u.id = 1 OR u.id = 2")
            .expect("DF OR 失败"),
        &["uname"],
    ));
    let exp = expected(vec![vec![json!("alice")], vec![json!("bob")]]);
    assert_eq!(a, exp, "compound OR 应命中 alice+bob: {a:?}");
    assert_eq!(b, exp, "B 侧对照失配");
}

/// join 上聚合：Aggregate + 多表 fields 走 `execute_aggregate_joined_route`
/// （A60）——COUNT + SUM over JOIN 膨胀行与 SQL GROUP BY 聚合双通道对拍。
/// 夹具不变：alice 2 单（100+250）、bob 1 单（50）。
#[test]
fn s7_aggregate_on_join_matches_sql_groupby() {
    let db = setup();
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"]), ("orders", &["amount"])]),
        aggregate: Some(AggregateSpec {
            aggregates: vec![
                AggregateField { function: AggregateFunction::Count, field: Some("*".into()), alias: Some("cnt".into()) },
                AggregateField { function: AggregateFunction::Sum, field: Some("orders.amount".into()), alias: Some("total".into()) },
            ],
            group_by: vec!["name".into()],
            having: HashMap::new(),
        }),
        ..Default::default()
    };
    let resp = exec_dsqp(&db, &req).expect("DSQP join 聚合失败");
    let a = norm(a_rows(&resp, &["name", "cnt", "total"]));
    let b = norm(b_rows(
        &exec_df(
            &db,
            "SELECT u.name AS uname, COUNT(*) AS cnt, SUM(o.amount) AS total \
             FROM users u JOIN orders o ON u.id = o.user_id GROUP BY u.name",
        )
        .expect("DF GROUP BY 失败"),
        &["uname", "cnt", "total"],
    ));
    let exp = expected(vec![
        vec![json!("alice"), json!(2), json!(350)],
        vec![json!("bob"), json!(1), json!(50)],
    ]);
    assert_eq!(a, exp, "A join 聚合（A60 路由）失配: {a:?}");
    assert_eq!(b, exp, "B 侧对照失配");
}

/// smart-error 契约：dry_run 对未知过滤字段返回 data 内 FIELD_NOT_FOUND 条目
/// + relation path 建议（dispatch_validate.rs 真实契约面——MCP 层
/// suggestion.corrected_query 生产者为零，契约可断言面即此）。
#[test]
fn s7_smart_error_field_not_found_with_hint() {
    let db = setup();
    let mut req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"])]),
        filters: HashMap::from([("amount".to_string(), json!({"$gte": 100}))]), // users 无 amount（orders 才有）
        ..Default::default()
    };
    req.dry_run = Some(true);
    let resp = exec_dsqp(&db, &req).expect("dry_run 不应传输层失败");
    let payload = serde_json::to_string(&resp.data).unwrap();
    assert!(
        payload.contains("FIELD_NOT_FOUND"),
        "未知字段应标记 FIELD_NOT_FOUND: {payload}"
    );
    assert!(
        payload.contains("relation path") || payload.contains("other_table"),
        "建议文本应指向 relation path 形态: {payload}"
    );
    // 裸执行语义（实况锚定）：未知字段过滤按 SQL 语义判 false → 静默空集
    //（join/helpers.rs A-82-5"字段不存在按 SQL 语义返回 false"——文档化
    // 选择，非缺陷；与 delete.rs 的"解析不出条件即拒绝"护栏不同面）。
    // 契约钉两点：成功状态 + 零行（不得部分命中/全表放行）。
    let real = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields: fields_map(&[("users", &["name"])]),
        filters: HashMap::from([("amount".to_string(), json!({"$gte": 100}))]),
        ..Default::default()
    };
    let r = exec_dsqp(&db, &real).expect("裸执行不应传输层失败");
    assert_eq!(r.status, "success");
    assert!(
        r.data.is_empty(),
        "未知字段按 SQL 语义应过滤为空集（不得全表放行）: {:?}",
        r.data
    );
}
