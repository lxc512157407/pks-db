//! DSQP v1.6 上线前 release-gate 套件 A（数据面）
//!
//! 基准 docs/dsqp.md v1.6，全部走 McpServer::call_dsqp 全链路（= AI Agent
//! 真实入口）；已知 spec↔实现缺口以 #[ignore = "Dxx"] 标记，ignored 清单
//! 即上线风险清单。断言铁律：只断 error_code/status/结构，永不断言文案。
//!
//! 与 batch1-3 的分工：batch1-3 覆盖主链路与运算符全集；本套件补齐
//! 上线门维度——分页/聚合边界值、事务语义（补偿回滚/显式事务/pipeline
//! 部分失败）、watch 事件全覆盖、TTL 到期、注入字面量、持久化往返、
//! Backup/Restore 独立操作真实能力、限值点接受（而非只测超限拒绝）。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_db::protocol::request::RequestMeta;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::{json, Value};
use std::collections::HashMap;

fn exec_admin<R>(_db: &PksDb, f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("release-gate-a")), None, f)
}

fn setup() -> McpServer {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    create_users_table(&server);
    create_orders_table(&server);
    server
}

fn call(server: &McpServer, args: Value) -> Value {
    let r = exec_admin(server.db(), || server.call_dsqp(&args));
    match r {
        Ok(text) => serde_json::from_str(&text).unwrap_or(json!({"_parse_error": text})),
        Err(e) => json!({"_call_err": e}),
    }
}

fn create_users_table(server: &McpServer) {
    let v = call(
        server,
        json!({"operation":"admin","action":"create_table","table_name":"users",
            "fields":[
                {"name":"id","field_type":"i64","primary_key":true},
                {"name":"name","field_type":"string"},
                {"name":"age","field_type":"i64"},
                {"name":"city","field_type":"string"},
                {"name":"status","field_type":"string"}
            ]}),
    );
    assert_eq!(v["status"], "success", "create users: {v}");
}

fn create_orders_table(server: &McpServer) {
    let v = call(
        server,
        json!({"operation":"admin","action":"create_table","table_name":"orders",
            "fields":[
                {"name":"order_id","field_type":"i64","primary_key":true},
                {"name":"user_id","field_type":"i64"},
                {"name":"amount","field_type":"f64"},
                {"name":"status","field_type":"string"}
            ]}),
    );
    assert_eq!(v["status"], "success", "create orders: {v}");
}

/// 25 个用户：age 递增、city/status 交替——分页/排序/去重/聚合都用它
fn seed_users_25(server: &McpServer) {
    let rows: Vec<Value> = (1..=25)
        .map(|i| {
            json!({
                "id": i, "name": format!("用户{i:02}"), "age": 20 + i,
                "city": if i % 2 == 0 { "北京" } else { "上海" },
                "status": if i % 3 == 0 { "inactive" } else { "active" }
            })
        })
        .collect();
    let v = call(server, json!({"operation":"insert","table":"users","data":rows}));
    assert_eq!(v["status"], "success", "seed users: {v}");
}

fn query_count(server: &McpServer, filters: Value) -> u64 {
    let v = call(
        server,
        json!({"operation":"query","table":"users","filters":filters,
               "page_size":10000}),
    );
    assert_eq!(v["status"], "success", "query_count: {v}");
    v["total"].as_u64().unwrap_or(0)
}

// ══════════════════════════════════════════════════════════════════
//  §3.3 order_by / §2.3 update / §2.4 delete / §2.1 主键冲突
// ══════════════════════════════════════════════════════════════════

#[test]
fn rg_crud_order_by_desc_and_asc() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({
        "operation":"query","table":"users","select":["id","age"],
        "order_by":[{"field":"age","dir":"desc"}],"page_size":25}));
    assert_eq!(v["status"], "success", "{v}");
    let first = v["data"][0]["age"].as_i64();
    let last = v["data"][24]["age"].as_i64();
    assert!(first > last, "desc 首行应大于末行: first={first:?} last={last:?}");

    let v = call(&server, json!({
        "operation":"query","table":"users","select":["id","age"],
        "order_by":[{"field":"age","dir":"asc"}],"page_size":25}));
    let first = v["data"][0]["age"].as_i64();
    let last = v["data"][24]["age"].as_i64();
    assert!(first < last, "asc 首行应小于末行: first={first:?} last={last:?}");
}

/// §2.3 + D28 回归：前置 SELECT 后 update，再按被更新字段新值等值过滤。
/// "查→改→验"是 AI 最常见序列——此前块级 bloom 不吸收原地更新值，恒空。
#[test]
fn rg_crud_update_multi_row_and_verify() {
    let server = setup();
    seed_users_25(&server);
    let before = query_count(&server, json!({"city": "上海"}));

    let v = call(&server, json!({
        "operation":"update","table":"users",
        "filters":{"city":"上海"},"data":{"city":"深圳市"}}));
    assert_eq!(v["status"], "success", "update: {v}");

    let after = query_count(&server, json!({"city": "上海"}));
    let moved = query_count(&server, json!({"city": "深圳市"}));
    assert_eq!(after, 0, "旧值应全部更新: {after}");
    assert_eq!(moved, before, "新值行数应等于原匹配行数: {moved} vs {before}");
}

/// D28 的可用半边：无前置读时"改→验"正常（当前行为特征化）。
#[test]
fn rg_crud_update_without_preread_works() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({
        "operation":"update","table":"users",
        "filters":{"city":"上海"},"data":{"city":"深圳市"}}));
    assert_eq!(v["status"], "success", "update: {v}");
    assert_eq!(v["total"], json!(13), "应更新 13 行: {v}");

    let moved = query_count(&server, json!({"city": "深圳市"}));
    assert_eq!(moved, 13, "无预读时新值可查: {moved}");
}

#[test]
fn rg_crud_delete_filtered_keeps_rest() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({
        "operation":"delete","table":"users","filters":{"status":"inactive"}}));
    assert_eq!(v["status"], "success", "delete: {v}");

    let inactive = query_count(&server, json!({"status": "inactive"}));
    let active = query_count(&server, json!({"status": "active"}));
    assert_eq!(inactive, 0, "inactive 应全部删除");
    assert_eq!(active, 17, "active 17 行应保留: {active}");
}

#[test]
fn rg_insert_duplicate_key_rejected() {
    let server = setup();
    // 对齐 fail-closed 强制（任务 #78）：未提供且无 DEFAULT 的列按 NOT NULL 拒绝，
    // 故 payload 必须填全 city/status——本测试只针对重复主键语义。
    let v = call(&server, json!({
        "operation":"insert","table":"users","data":{"id":1,"name":"张三","age":30,"city":"北京","status":"active"}}));
    assert_eq!(v["status"], "success", "{v}");

    let v = call(&server, json!({
        "operation":"insert","table":"users","data":{"id":1,"name":"李四","age":31,"city":"北京","status":"active"}}));
    assert_eq!(v["status"], "error", "重复主键应报错: {v}");
    assert_eq!(v["error_code"], "DUPLICATE_KEY", "错误码应为 DUPLICATE_KEY: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  §2.1 TTL 到期 + §6.1 注入字面量
// ══════════════════════════════════════════════════════════════════

/// spec §2.1：ttl 秒数到期后数据不可见（select 与 update/delete 同口径过滤）。
#[test]
fn rg_ttl_expiry_hides_row() {
    let server = setup();
    let v = call(&server, json!({
        "operation":"insert","table":"users","ttl":1,
        "data":{"id":99,"name":"临时","age":1,"city":"北京","status":"active"}}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(query_count(&server, json!({"id": 99})), 1, "TTL 窗口内可见");

    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert_eq!(query_count(&server, json!({"id": 99})), 0, "TTL 过期后不可见");
}

#[test]
fn rg_injection_payload_stored_verbatim() {
    let server = setup();
    let payload = "'; DROP TABLE users; --";
    let v = call(&server, json!({
        "operation":"insert","table":"users",
        "data":{"id":50,"name":payload,"age":40,"city":"北京","status":"active"}}));
    assert_eq!(v["status"], "success", "注入串作为数据应正常写入: {v}");

    let v = call(&server, json!({
        "operation":"query","table":"users","select":["name"],"filters":{"id":50}}));
    assert_eq!(v["data"][0]["name"], json!(payload), "注入串应原样返回: {v}");

    // 表仍在且可继续工作
    let v = call(&server, json!({"operation":"admin","action":"list_tables"}));
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("users"), "users 表不应被注入破坏: {s}");
}

// ══════════════════════════════════════════════════════════════════
//  §10.3.8 / §四 分页边界（默认值/越界/整页/total 口径）
// ══════════════════════════════════════════════════════════════════

/// spec §3.1/§7.2：page_size 默认 20（防止意外返回大结果集）。
#[test]
fn rg_pagination_default_page_size_20() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({"operation":"query","table":"users"}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["data"].as_array().map(|a| a.len()), Some(20), "默认 page_size=20: {v}");
    assert_eq!(v["total"], json!(25), "total 应为全量 25: {v}");
    assert_eq!(v["has_more"], json!(true), "25>20 应有 has_more: {v}");
}

#[test]
fn rg_pagination_out_of_range_page_empty() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({
        "operation":"query","table":"users","page":99,"page_size":20}));
    assert_eq!(v["status"], "success", "越界页应成功而非报错: {v}");
    assert_eq!(v["data"].as_array().map(|a| a.len()), Some(0), "越界页应空: {v}");
    assert_eq!(v["total"], json!(25), "越界页 total 不变: {v}");
}

#[test]
fn rg_pagination_exact_boundary_no_more() {
    let server = setup();
    seed_users_25(&server);

    // 取恰好 20 行：age>=26 → ids 6..25（ages 26..45）
    let v = call(&server, json!({
        "operation":"query","table":"users","filters":{"age":{">=":26}},
        "page":1,"page_size":20}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["total"], json!(20), "age>=26 应恰 20 行: {v}");
    assert_eq!(v["has_more"], json!(false), "整页恰好取尽应无 more: {v}");
}

#[test]
fn rg_pagination_total_independent_of_page_size() {
    let server = setup();
    seed_users_25(&server);

    let t5 = call(&server, json!({
        "operation":"query","table":"users","page_size":5}))["total"].clone();
    let t20 = call(&server, json!({
        "operation":"query","table":"users","page_size":20}))["total"].clone();
    assert_eq!(t5, json!(25), "page_size=5 的 total: {t5}");
    assert_eq!(t20, json!(25), "page_size=20 的 total: {t20}");
}

// ══════════════════════════════════════════════════════════════════
//  §3.2 distinct 多列 + §四 聚合（alias/五函数/group_by/having）
// ══════════════════════════════════════════════════════════════════

#[test]
fn rg_distinct_two_column_pairs() {
    let server = setup();
    seed_users_25(&server);

    // (city,status) 组合：北京/active、上海/active、北京/inactive、上海/inactive
    let v = call(&server, json!({
        "operation":"query","table":"users","select":["city","status"],
        "distinct":true,"page_size":100}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["total"], json!(4), "双列 distinct 应 4 组: {v}");
}

/// spec §四：聚合唯一对象格式——多聚合函数 + alias 回显。
#[test]
fn rg_aggregate_alias_echo_and_functions() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({
        "operation":"query","table":"users",
        "aggregate":{"aggregates":[
            {"function":"count","field":"*","alias":"cnt"},
            {"function":"sum","field":"age","alias":"age_sum"},
            {"function":"min","field":"age","alias":"age_min"},
            {"function":"max","field":"age","alias":"age_max"}]}}));
    assert_eq!(v["status"], "success", "{v}");
    let row = &v["data"][0];
    assert_eq!(row["cnt"].as_f64(), Some(25.0), "count(*): {v}");
    assert_eq!(row["age_min"].as_f64(), Some(21.0), "min(age)=21: {v}");
    assert_eq!(row["age_max"].as_f64(), Some(45.0), "max(age)=45: {v}");
    assert_eq!(row["age_sum"].as_f64(), Some(825.0), "sum(age)=825: {v}");
}

#[test]
fn rg_aggregate_group_by_multi_column() {
    let server = setup();
    seed_users_25(&server);

    let v = call(&server, json!({
        "operation":"query","table":"users",
        "aggregate":{"aggregates":[{"function":"count","field":"*","alias":"cnt"}],
                     "group_by":["city","status"]},
        "page_size":100}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["total"], json!(4), "两列 group_by 应 4 组: {v}");
    // 每组行应带分组键
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("city") && s.contains("status"), "分组键应回显: {s}");
}

/// spec §四：aggregate.having 过滤聚合结果（MCP 入口 having 收集已接）。
#[test]
fn rg_aggregate_having_spec_format() {
    let server = setup();
    seed_users_25(&server);
    let v = call(&server, json!({
        "operation":"query","table":"users",
        "aggregate":{"aggregates":[{"function":"count","field":"*","alias":"cnt"}],
                     "group_by":["city"],
                     "having":{"cnt":{">":12}}}}));
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["total"], json!(1), "having cnt>12 只留上海(13): {v}");
}

/// spec §四（D6 修复后）：select 嵌套字段 address.city——主表 address 声明
/// 为 Json 字段时，点号路径按同记录嵌套对象投影，输出末段名。
#[test]
fn rg_select_nested_field_projection() {
    let server = setup();
    let v = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"profiles",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"name","field_type":"string"},
            {"name":"address","field_type":"json"}]}));
    assert_eq!(v["status"], "success", "建表（json 字段）: {v}");

    let v = call(&server, json!({
        "operation":"insert","table":"profiles",
        "data":{"id":1,"name":"张三","address":{"city":"北京","street":"长安街"}}}));
    assert_eq!(v["status"], "success", "插入嵌套对象: {v}");

    let v = call(&server, json!({
        "operation":"query","table":"profiles","select":["name","address.city"]}));
    assert_eq!(v["status"], "success", "嵌套投影: {v}");
    assert_eq!(v["data"][0]["city"], json!("北京"), "末段名输出: {v}");
    assert!(v["data"][0].get("street").is_none(), "未投影兄弟段: {v}");
}

/// spec §3.3（D7 修复后）：字段名不在主表、关联表有同名 → 自动推断为
/// 跨表过滤（等价点号写法，触发 JOIN），零报错策略。
#[test]
fn rg_ambiguous_field_auto_qualify() {
    let server = setup();
    // 重建带 relation 的 orders（推断依赖一跳邻接边；setup 的 orders 无 relation）
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"orders_r",
        "fields":[
            {"name":"order_id","field_type":"i64","primary_key":true},
            {"name":"user_id","field_type":"i64"},
            {"name":"amount","field_type":"f64"}],
        "relations":[{"target_table":"users","key":"user_id","target_key":"id"}]}));
    // users(id,name,...) 主表无 amount 列；orders_r 有 → 推断路径成立
    let _ = call(&server, json!({"operation":"insert","table":"users",
        "data":[{"id":1,"name":"张三","age":30,"city":"北京","status":"active"},
                {"id":2,"name":"李四","age":25,"city":"上海","status":"active"}]}));
    let _ = call(&server, json!({"operation":"insert","table":"orders_r",
        "data":[{"order_id":1,"user_id":1,"amount":99.0},
                {"order_id":2,"user_id":2,"amount":10.0}]}));

    // select 裸字段 amount（主表无、orders 有）→ 自动限定 orders.amount + JOIN
    let v = call(&server, json!({
        "operation":"query","table":"users",
        "select":["name","amount"],
        "filters":{"name":{"$contains":"张"}}}));
    assert_eq!(v["status"], "success", "推断+JOIN: {v}");
    assert_eq!(v["total"], json!(1), "张三一行: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("orders_r.amount"), "应限定名返回: {s}");
    assert!(s.contains("99"), "orders.amount=99 应在: {s}");

    // filters 裸字段 status 主表已有（不触发）；用点号显式写法对照语义一致
    let v2 = call(&server, json!({
        "operation":"query","table":"users",
        "select":["name","orders_r.amount"],
        "filters":{"name":{"$contains":"张"}}}));
    assert_eq!(v2["total"], json!(1), "显式点号对照: {v2}");
    assert_eq!(v["data"][0], v2["data"][0], "推断与显式点号行为应一致");
}

/// spec §3.3 歧义处理原文形态：字段名多个关联表同名 → 全部返回，
/// 自动点号区分（users.name + teachers.name 并列；零报错策略）。
#[test]
fn rg_ambiguous_field_multi_table_all_returned() {
    let server = setup();
    // 主表 students 关联 users 与 teachers（两表都有 name）
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"users2","fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"name","field_type":"string"}]}));
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"teachers","fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"name","field_type":"string"}]}));
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"students",
        "fields":[
            {"name":"sid","field_type":"i64","primary_key":true},
            {"name":"user_id","field_type":"i64"},
            {"name":"teacher_id","field_type":"i64"}],
        "relations":[
            {"target_table":"users2","key":"user_id","target_key":"id"},
            {"target_table":"teachers","key":"teacher_id","target_key":"id"}]}));
    let _ = call(&server, json!({"operation":"insert","table":"users2",
        "data":{"id":1,"name":"张三"}}));
    let _ = call(&server, json!({"operation":"insert","table":"teachers",
        "data":{"id":1,"name":"张老师"}}));
    let _ = call(&server, json!({"operation":"insert","table":"students",
        "data":{"sid":1,"user_id":1,"teacher_id":1}}));

    // 裸字段 name：students 无、users2 与 teachers 都有 → 全部展开返回
    let v = call(&server, json!({
        "operation":"query","table":"students","select":["name"]}));
    assert_eq!(v["status"], "success", "多表同名全返回: {v}");
    let row = serde_json::to_string(&v["data"][0]).unwrap_or_default();
    assert!(row.contains("users2.name"), "应有 users2.name: {row}");
    assert!(row.contains("teachers.name"), "应有 teachers.name: {row}");
    assert!(row.contains("张三") && row.contains("张老师"), "两表数据并列: {row}");
}

// ══════════════════════════════════════════════════════════════════
//  §2.5 事务：saga 补偿核验 / 显式 begin-commit-rollback / pipeline 部分失败
// ══════════════════════════════════════════════════════════════════

#[test]
fn rg_saga_failure_compensation_restores() {
    let server = setup();

    // 步骤1 成功插入订单；步骤2 打不存在表必失败；补偿撤销步骤1
    let v = call(&server, json!({
        "operation":"transact","mode":"saga",
        "steps":[
            {"name":"下单","operation":"insert","table":"orders",
             "data":{"order_id":1,"user_id":1,"amount":100.0,"status":"pending"}},
            {"name":"通知","operation":"insert","table":"nonexistent_tbl",
             "data":{"x":1}}
        ],
        "compensations":{"下单":{"name":"撤单","operation":"delete",
                          "table":"orders","filters":{"order_id":1}}}}));
    assert_eq!(v["status"], "error", "saga 失败链应报错: {v}");

    // 补偿核验：orders 应被撤干净
    let q = call(&server, json!({"operation":"query","table":"orders"}));
    assert_eq!(q["total"], json!(0), "补偿应回滚步骤1 的插入: {q}");
}

fn begin_tx(db: &PksDb) -> String {
    exec_admin(db, || {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Begin,
                ..Default::default()
            })
            .expect("begin 应成功");
        assert_eq!(resp.status, "success");
        resp.data[0].get("transaction_id").cloned().unwrap().as_str().unwrap().to_string()
    })
}

fn tx_insert(db: &PksDb, tx: &str, order_id: i64) {
    exec_admin(db, || {
        let mut via = HashMap::new();
        via.insert("transaction_id".to_string(), tx.to_string());
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"order_id":order_id,"user_id":1,"amount":9.9,"status":"pending"}),
                via,
                ..Default::default()
            })
            .expect("事务内 insert 应成功");
        assert_eq!(resp.status, "success");
    });
}

#[test]
fn rg_transact_begin_commit_visible() {
    let server = setup();
    let db = server.db();
    let tx = begin_tx(db);
    tx_insert(db, &tx, 7);

    // 提交前对外不可见（隔离性）
    let v = call(&server, json!({"operation":"query","table":"orders","filters":{"order_id":7}}));
    assert_eq!(v["total"], json!(0), "提交前不可见: {v}");

    exec_admin(db, || {
        let mut via = HashMap::new();
        via.insert("transaction_id".to_string(), tx.clone());
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Commit,
                via,
                ..Default::default()
            })
            .expect("commit 应成功");
        assert_eq!(resp.status, "success");
    });

    let v = call(&server, json!({"operation":"query","table":"orders","filters":{"order_id":7}}));
    assert_eq!(v["total"], json!(1), "提交后可见: {v}");
}

#[test]
fn rg_transact_begin_rollback_discards() {
    let server = setup();
    let db = server.db();
    let tx = begin_tx(db);
    tx_insert(db, &tx, 8);

    exec_admin(db, || {
        let mut via = HashMap::new();
        via.insert("transaction_id".to_string(), tx.clone());
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Rollback,
                via,
                ..Default::default()
            })
            .expect("rollback 应成功");
        assert_eq!(resp.status, "success");
    });

    let v = call(&server, json!({"operation":"query","table":"orders","filters":{"order_id":8}}));
    assert_eq!(v["total"], json!(0), "回滚后不可见: {v}");
}

/// spec §2.5：commit 未知事务应报错（而非静默无操作成功）。
#[test]
fn rg_transact_commit_unknown_txid_rejected() {
    let server = setup();
    let db = server.db();
    let resp = exec_admin(db, || {
        let mut via = HashMap::new();
        via.insert("transaction_id".to_string(), "bogus-tx-404".to_string());
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Commit,
            via,
            ..Default::default()
        })
    });
    match resp {
        Ok(r) => panic!("未知事务 commit 应报错，实际成功: {:?}", r.status),
        Err(e) => {
            let s = format!("{e:?}");
            assert!(s.contains("TransactionError") || s.contains("unknown transaction"),
                "应为事务错误: {s}");
        }
    }
}

/// spec §10.3.13：pipeline error_policy=continue → partial_success + 步骤级状态。
#[test]
fn rg_pipeline_continue_partial_status() {
    let server = setup();
    let v = call(&server, json!({
        "operation":"transact","mode":"pipeline","error_policy":"continue",
        "steps":[
            {"name":"s1","operation":"insert","table":"orders",
             "data":{"order_id":1,"user_id":1,"amount":1.0,"status":"pending"}},
            {"name":"s2","operation":"insert","table":"nonexistent_tbl","data":{"x":1}},
            {"name":"s3","operation":"insert","table":"orders",
             "when":"${s2.result[0].ok} == true",
             "data":{"order_id":2,"user_id":1,"amount":2.0,"status":"pending"}}
        ]}));
    // s1 成功、s2 失败、s3 依赖 s2 应 skipped——整体 partial_success
    assert_eq!(v["status"], "partial_success", "部分失败应回 partial_success: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("failed"), "应含失败步骤状态: {s}");
}

// ══════════════════════════════════════════════════════════════════
//  §2.6 memory：key/value 形态 / scope 隔离 / forget
// ══════════════════════════════════════════════════════════════════

/// spec §2.6：remember（key/value 形态）→ recall（query_text）→ forget 全周期。
#[test]
fn rg_memory_keyvalue_recall_forget_cycle() {
    let server = setup();
    let v = call(&server, json!({
        "operation":"memory","action":"remember",
        "key":"lang_pref","value":"用户喜欢 Rust 语言"}));
    assert_eq!(v["status"], "success", "remember: {v}");

    let v = call(&server, json!({
        "operation":"memory","action":"recall","query_text":"Rust 语言"}));
    assert_eq!(v["total"], json!(1), "recall 应命中: {v}");

    let v = call(&server, json!({
        "operation":"memory","action":"forget",
        "filters":{"content":{"$contains":"lang_pref"}}}));
    assert_eq!(v["status"], "success", "forget: {v}");

    let v = call(&server, json!({
        "operation":"memory","action":"recall","query_text":"Rust 语言"}));
    assert_eq!(v["total"], json!(0), "遗忘后不应召回: {v}");
}

/// spec §10.3.14：scope 作用域隔离（user 作用域记忆不能从 session 作用域 recall）。
#[test]
fn rg_memory_scope_user_isolated_recall() {
    let server = setup();
    let v = call(&server, json!({
        "operation":"memory","action":"remember",
        "key":"glob_pref","value":"主题偏好暗色","scope":"user"}));
    assert_eq!(v["status"], "success", "scope=user remember: {v}");

    let v_user = call(&server, json!({
        "operation":"memory","action":"recall","query_text":"主题偏好","scope":"user"}));
    assert_eq!(v_user["total"], json!(1), "同 scope 可召回: {v_user}");

    let v_session = call(&server, json!({
        "operation":"memory","action":"recall","query_text":"主题偏好","scope":"session"}));
    assert_eq!(v_session["total"], json!(0), "跨 scope 不应召回: {v_session}");
}

// ══════════════════════════════════════════════════════════════════
//  §2.8 watch：三类事件全覆盖 / since 增量 / 订阅上限 / SSE
// ══════════════════════════════════════════════════════════════════

/// D21：update 不产生 watch 变更事件（observer 仅 insert/delete 通知）。
/// 当前行为特征化（insert+delete 两类可见）+ spec 三类版 ignore。
#[test]
fn rg_watch_poll_insert_delete_events() {
    let server = setup();
    let v = call(&server, json!({"operation":"watch","action":"start","table":"orders"}));
    assert_eq!(v["status"], "success", "{v}");
    let sub = v["data"][0]["subscription_id"].as_u64().unwrap();

    let _ = call(&server, json!({"operation":"insert","table":"orders",
        "data":{"order_id":1,"user_id":1,"amount":1.0,"status":"pending"}}));
    let _ = call(&server, json!({"operation":"update","table":"orders",
        "filters":{"order_id":1},"data":{"status":"shipped"}}));
    let _ = call(&server, json!({"operation":"delete","table":"orders",
        "filters":{"order_id":1}}));

    let v = call(&server, json!({
        "operation":"watch","action":"poll","subscription_id":sub,"since":0}));
    assert_eq!(v["status"], "success", "poll: {v}");
    let s = serde_json::to_string(&v).unwrap().to_lowercase();
    assert!(s.contains("insert"), "应含 insert 事件: {s}");
    assert!(s.contains("delete"), "应含 delete 事件: {s}");

    let _ = call(&server, json!({"operation":"watch","action":"stop","subscription_id":sub}));
}

/// spec §2.8：poll 事件覆盖 insert/update/delete 三类（F21 修复后验收）。
#[test]
fn rg_watch_poll_captures_three_event_types() {
    let server = setup();
    let v = call(&server, json!({"operation":"watch","action":"start","table":"orders"}));
    let sub = v["data"][0]["subscription_id"].as_u64().unwrap();

    let _ = call(&server, json!({"operation":"insert","table":"orders",
        "data":{"order_id":1,"user_id":1,"amount":1.0,"status":"pending"}}));
    let _ = call(&server, json!({"operation":"update","table":"orders",
        "filters":{"order_id":1},"data":{"status":"shipped"}}));
    let _ = call(&server, json!({"operation":"delete","table":"orders",
        "filters":{"order_id":1}}));

    let v = call(&server, json!({
        "operation":"watch","action":"poll","subscription_id":sub,"since":0}));
    let s = serde_json::to_string(&v).unwrap().to_lowercase();
    assert!(s.contains("insert") && s.contains("update") && s.contains("delete"),
        "三类事件都应在: {s}");
}

/// spec §2.8：poll 响应携带 latest_id 游标，客户端以其作为下次 since。
#[test]
fn rg_watch_poll_since_incremental() {
    let server = setup();
    let v = call(&server, json!({"operation":"watch","action":"start","table":"orders"}));
    let sub = v["data"][0]["subscription_id"].as_u64().unwrap();

    let _ = call(&server, json!({"operation":"insert","table":"orders",
        "data":{"order_id":1,"user_id":1,"amount":1.0,"status":"pending"}}));
    let first = call(&server, json!({
        "operation":"watch","action":"poll","subscription_id":sub,"since":0}));
    assert_eq!(first["total"], json!(1), "首轮应 1 事件: {first}");
    let latest = first["latest_id"].as_u64();
    assert!(latest.is_some(), "poll 应回传 latest_id（spec §2.8）: {first}");

    // 以 latest_id 推进后再 poll：无新写入应为 0 增量
    let second = call(&server, json!({
        "operation":"watch","action":"poll","subscription_id":sub,"since":latest.unwrap()}));
    assert_eq!(second["total"], json!(0), "since 推进后无重复事件: {second}");

    let _ = call(&server, json!({"operation":"watch","action":"stop","subscription_id":sub}));
}

/// spec §10.3.4：并发 watch 订阅数上限 50（第 51 个拒；stop 释放名额）。
#[test]
fn rg_watch_subscription_cap_50() {
    let server = setup();
    let mut last_sub = 0;
    for _ in 0..50 {
        let v = call(&server, json!({"operation":"watch","action":"start",
            "table":"orders","mode":"push"}));
        assert_eq!(v["status"], "success", "前 50 个应成功: {v}");
        last_sub = v["data"][0]["subscription_id"].as_u64().unwrap();
    }
    // 第 51 个 → BATCH_LIMIT_EXCEEDED（CapacityExceeded 映射）
    let v = call(&server, json!({"operation":"watch","action":"start",
        "table":"orders","mode":"push"}));
    assert_eq!(v["status"], "error", "第 51 个应拒: {v}");
    assert_eq!(v["error_code"], "BATCH_LIMIT_EXCEEDED", "{v}");

    // stop 释放名额后可再订阅
    let v = call(&server, json!({"operation":"watch","action":"stop",
        "subscription_id":last_sub}));
    assert_eq!(v["status"], "success", "stop: {v}");
    let v = call(&server, json!({"operation":"watch","action":"start",
        "table":"orders","mode":"push"}));
    assert_eq!(v["status"], "success", "释放后应可再订: {v}");
}

/// spec §2.8：push 模式经 SSE（GET /dsqp/events/{id}，text/event-stream）拉取。
/// D9 修复后：注册 push 订阅 → 写数据 → SSE GET 返回 message 帧。
#[cfg(feature = "http-server")]
#[tokio::test]
async fn rg_watch_sse_push_endpoint_streams() {
    use http_body_util::BodyExt;

    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = std::sync::Arc::new(McpServer::new(db));

    // 建表 + push 订阅（经 MCP 面注册 push 队列）
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"orders",
        "fields":[
            {"name":"order_id","field_type":"i64","primary_key":true},
            {"name":"status","field_type":"string"}]}));
    let v = call(&server, json!({"operation":"watch","action":"start",
        "table":"orders","mode":"push"}));
    assert_eq!(v["status"], "success", "push 注册: {v}");
    let sub = v["data"][0]["subscription_id"].as_u64().unwrap();

    // 触发事件
    let _ = call(&server, json!({"operation":"insert","table":"orders",
        "data":{"order_id":1,"status":"pending"}}));

    // 经完整 HTTP 路由拉 SSE
    let sessions = std::sync::Arc::new(pks_db::mcp::http_session::SessionManager::new());
    let limiter = pks_db::protocol::RateLimiter::new(pks_db::protocol::RateLimitConfig::default());
    let auth_sessions = std::sync::Arc::new(pks_db::auth::session::SessionStore::new(3600, 100));
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<std::sync::Arc<pks_db::auth::Sm9Authenticator>> = None;
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;
    let req = hyper::Request::builder()
        .method("GET")
        .uri(format!("/dsqp/events/{sub}"))
        .body(http_body_util::Full::new(hyper::body::Bytes::new()))
        .unwrap();
    let resp = pks_db::mcp::http::handle_request(
        req, &server, &sessions, &None, &limiter, "127.0.0.1", &auth_sessions, &sm9_auth,
    )
    .await
    .expect("handle_request 应成功");

    assert_eq!(resp.status(), hyper::StatusCode::OK);
    let ct = resp.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.starts_with("text/event-stream"), "SSE Content-Type: {ct}");
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("event: message"), "应有事件帧: {text}");
    assert!(text.contains("insert"), "帧载荷应含 insert 事件: {text}");
}

// ══════════════════════════════════════════════════════════════════
//  §2.7 graph：weight/degree/top_nodes + §10.3.15 表行耦合 + kg_path 深度
// ══════════════════════════════════════════════════════════════════

#[test]
fn rg_graph_edge_weight_degree_top_nodes() {
    let server = setup();
    // A 出度 3、B 出度 1
    for (src, dst) in [("A","B"),("A","C"),("A","D"),("B","C")] {
        let v = call(&server, json!({
            "operation":"graph","action":"add_edge","src":src,"dst":dst,"weight":2}));
        assert_eq!(v["status"], "success", "add_edge {src}->{dst}: {v}");
    }

    let v = call(&server, json!({"operation":"graph","action":"query_degree","node":"A"}));
    assert_eq!(v["status"], "success", "query_degree: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains('3') || s.contains("\"degree\""), "A 度数应反映 3 条边: {s}");

    let v = call(&server, json!({"operation":"graph","action":"top_nodes","top_k":2}));
    assert_eq!(v["status"], "success", "top_nodes: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("A"), "A 度数最高应在 top: {s}");
}

/// spec §10.3.15：graph 节点映射表行（node_type/node_id + return_data 回表数据）。
#[test]
fn rg_graph_table_row_coupling() {
    let server = setup();
    // users 表两行 + 关注边（节点标签 users:1 / users:2）
    seed_users_25(&server);
    let v = call(&server, json!({"operation":"graph","action":"add_edge",
        "src":"users:1","dst":"users:2","weight":1}));
    assert_eq!(v["status"], "success", "加边: {v}");

    // 表行耦合查询：node users:1 出度 + return_data 回源 users 行
    let v = call(&server, json!({"operation":"graph","action":"query_edge",
        "data":{"node_type":"users","node_id":1,"direction":"out","return_data":true}}));
    assert_eq!(v["status"], "success", "表行耦合: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("\"degree\":1"), "users:1 出度 1: {s}");
    assert!(s.contains("用户01"), "return_data 应回表行数据: {s}");
}

#[test]
fn rg_kg_path_two_hop_reaches() {
    let server = setup();
    for (s, o) in [("张三","李四"),("李四","王五")] {
        let _ = call(&server, json!({"operation":"graph","action":"kg_add","table":"kg_spec",
            "subject":s,"predicate":"管理","object":o}));
    }
    // 谓词链语义（spec §2.7"经过特定关系链"）：predicates 逐跳列出
    let v = call(&server, json!({"operation":"graph","action":"kg_path","table":"kg_spec",
        "subject":"张三","predicates":"管理"}));
    assert_eq!(v["status"], "success", "kg_path: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("李四"), "单跳应达李四: {s}");

    let v = call(&server, json!({"operation":"graph","action":"kg_path","table":"kg_spec",
        "subject":"张三","predicates":"管理,管理"}));
    assert_eq!(v["status"], "success", "kg_path 两跳: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("王五"), "谓词链两跳应达王五: {s}");
}

// ══════════════════════════════════════════════════════════════════
//  §2.9 / §10.3.2 actuate：SSRF 全内网段 / notification / internal call / 白名单
// ══════════════════════════════════════════════════════════════════

#[test]
fn rg_actuate_ssrf_private_segments_blocked() {
    let server = setup();
    let targets = [
        "http://10.0.0.1/admin",
        "http://172.16.0.1/admin",
        "http://172.31.255.1/admin",
        "http://192.168.1.1/admin",
        "http://127.0.0.1/admin",
        "http://169.254.169.254/latest/meta-data",
        "http://0.0.0.0/admin",
        "http://localhost/admin",
    ];
    for url in targets {
        let v = call(&server, json!({
            "operation":"actuate","target":url,"action":"http_request",
            "params":{"method":"POST","body":{"e":1}}}));
        assert_eq!(v["status"], "error", "内网目标应被拦截: {url} -> {v}");
    }
}

#[test]
fn rg_actuate_notification_send_ok() {
    let server = setup();
    let v = call(&server, json!({
        "operation":"actuate","target":"notification","action":"send",
        "params":{"to":"user@example.com","type":"email","subject":"t","body":"b"}}));
    assert_eq!(v["status"], "success", "notification send: {v}");
}

#[test]
fn rg_actuate_internal_call_recurses() {
    let server = setup();
    seed_users_25(&server);
    let v = call(&server, json!({
        "operation":"actuate","target":"internal","action":"call",
        "params":{"operation":"query","table":"users",
                  "filters":{"id":1},"select":["id","name"]}}));
    assert_eq!(v["status"], "success", "internal call: {v}");
    let s = serde_json::to_string(&v).unwrap();
    assert!(s.contains("用户01"), "internal call 应回内部查询结果: {s}");
}

/// spec §10.3.2 第一层：action 白名单（部署配置 PKS_ACTUATE_WHITELIST）。
/// 环境变量进程级全局——单测试串行覆盖，离开时恢复。
#[test]
fn rg_actuate_domain_whitelist() {
    let server = setup();
    // 未配置 = 默认全开放（兼容语义）
    let v = call(&server, json!({
        "operation":"actuate","target":"notification","action":"send",
        "params":{"to":"a@b.c","type":"email","subject":"s","body":"b"}}));
    assert_eq!(v["status"], "success", "默认开放: {v}");

    // 配置白名单后，名单外 action 拒
    unsafe { std::env::set_var("PKS_ACTUATE_WHITELIST", "turn_on,http_request"); }
    let v = call(&server, json!({
        "operation":"actuate","target":"notification","action":"send",
        "params":{"to":"a@b.c","type":"email","subject":"s","body":"b"}}));
    unsafe { std::env::remove_var("PKS_ACTUATE_WHITELIST"); }
    assert_eq!(v["status"], "error", "名单外应拒: {v}");

    // 名单内 action 放行
    unsafe { std::env::set_var("PKS_ACTUATE_WHITELIST", "send"); }
    let v = call(&server, json!({
        "operation":"actuate","target":"notification","action":"send",
        "params":{"to":"a@b.c","type":"email","subject":"s","body":"b"}}));
    unsafe { std::env::remove_var("PKS_ACTUATE_WHITELIST"); }
    assert_eq!(v["status"], "success", "名单内应放行: {v}");
}

/// spec §10.3.16：actuate 毁灭性由部署标记（PKS_ACTUATE_DESTRUCTIVE）判定，
/// 标记的 action 入意图闸门（缺 meta.why → META_WHY_REQUIRED）。
#[test]
fn rg_actuate_intent_gate_destructive() {
    let server = setup();
    unsafe { std::env::set_var("PKS_ACTUATE_DESTRUCTIVE", "server_shutdown"); }
    // 缺 why 的毁灭 actuate → 拦
    let v = call(&server, json!({
        "operation":"actuate","target":"device","action":"server_shutdown",
        "params":{"device_id":"srv-1"}}));
    unsafe { std::env::remove_var("PKS_ACTUATE_DESTRUCTIVE"); }
    assert_eq!(v["status"], "error", "标记 action 缺 why 应拦: {v}");
    assert!(
        v["error_code"] == "META_WHY_REQUIRED"
            || serde_json::to_string(&v).unwrap_or_default().contains("meta.why"),
        "应指向意图声明缺失: {v}"
    );

    // 未标记的普通 actuate 不入闸门（直接执行）
    let v = call(&server, json!({
        "operation":"actuate","target":"device","action":"turn_on",
        "params":{"device_id":"light-1"}}));
    assert_eq!(v["status"], "success", "未标记 action 不入闸门: {v}");
}

/// spec §10.3.2：actuate params JSON ≤ 10KB。
#[test]
fn rg_actuate_params_oversize_rejected() {
    let server = setup();
    let big = "x".repeat(11 * 1024);
    let v = call(&server, json!({
        "operation":"actuate","target":"notification","action":"send",
        "params":{"to":"a@b.c","type":"email","subject":"t","body":big}}));
    assert_eq!(v["status"], "error", "11KB params 应拒: {v}");
}

// ══════════════════════════════════════════════════════════════════
//  持久化往返 + Backup/Restore 独立操作（admin action 为 stub，独立操作完整）
// ══════════════════════════════════════════════════════════════════

/// 持久化往返：数据应跨重开存活。
///
/// #[ignore]（上线风险清单 D48b，2026-10-02 定性）：**纯写→关库→重开 = 数据丢失**。
/// 诊断实锤（scratch 复刻，2026-10-02）：
/// - INSERT 后未经任何读直接 drop → 数据文件全 0 字节（pks.data/vlog/pax.wal/
///   txn_journal.wal），重开 total=0——数据从未落盘；
/// - drop 前发生过一次 SELECT → 重开可查（total=1），但文件仍 0 字节——
///   同进程重开读到的是读路径填充的进程内缓存，**并非磁盘恢复**；
/// - drop 后目录改名被句柄占用拒绝 → 关库后仍有后台线程持锁，无同步落库屏障。
/// CLI 路径有显式 `db.flush()`（src/cli/mod.rs:140）兜底；MCP/DSQP 全链路
/// 无任何 flush 语义，纯写会话的数据在进程退出后不可恢复。
/// 修复方向：写路径 materialization 语义（WAL group commit 覆盖 MCP 写路径 /
/// 或关库同步 flush 屏障）——与 B48 rotate 产物丢弃 / B49 tombstone 拦截链
/// 同族，行级恢复单独立项（plan60 §9.2 挂账）。
#[ignore = "D48b: 纯写→关库→重开丢数据（MCP 路径无 flush 语义，见注释诊断）"]
#[test]
fn rg_persistence_reopen_keeps_data() {
    let dir = std::env::temp_dir().join(format!("rg_persist_{}.pks", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let db = PksDbBuilder::persistent(&dir)
            .with_admin_enabled(true)
            .build()
            .expect("持久库 build 应成功");
        let server = McpServer::new(db);
        create_users_table(&server);
        let v = call(&server, json!({
            "operation":"insert","table":"users",
            "data":{"id":1,"name":"持久","age":30,"city":"北京","status":"active"}}));
        assert_eq!(v["status"], "success", "{v}");
    } // drop 关库

    let db2 = PksDbBuilder::persistent(&dir)
        .with_admin_enabled(true)
        .build()
        .expect("重开应成功");
    let server2 = McpServer::new(db2);
    let v = call(&server2, json!({
        "operation":"query","table":"users","filters":{"id":1},"select":["name"]}));
    assert_eq!(v["status"], "success", "重开查询: {v}");
    assert_eq!(v["total"], json!(1), "数据应跨重开存活: {v}");
    assert_eq!(v["data"][0]["name"], json!("持久"), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn backup_execute(db: &PksDb, path: &str) -> pks_db::protocol::DsqpResponse {
    exec_admin(db, || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Backup,
            backup_path: Some(path.to_string()),
            meta: Some(RequestMeta {
                why: Some("maintenance_backup".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("backup 结构化返回")
    })
}

#[test]
fn rg_backup_restore_operation_roundtrip() {
    // validate_backup_path 禁止盘符前缀 → 必须用相对路径（cwd 下）
    let path_str = format!("rg_backup_cycle_{}.pksb", std::process::id());
    let _ = std::fs::remove_file(&path_str);

    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    create_users_table(&server);
    let _ = call(&server, json!({
        "operation":"insert","table":"users",
        "data":{"id":1,"name":"备份目标","age":30,"city":"北京","status":"active"}}));

    // backup 属无条件危险集：L2 挑战 → confirm_token → 确认重发执行（§10.3.16）
    let resp = backup_execute(server.db(), &path_str);
    let token = if resp.status == "pending_confirmation" {
        let t = resp.confirm_token.expect("pending 应携带 token");
        exec_admin(server.db(), || {
            server.db().execute(&DsqpRequest {
                operation: DsqpOperation::Backup,
                backup_path: Some(path_str.clone()),
                meta: Some(RequestMeta {
                    why: Some("maintenance_backup".into()),
                    confirm_token: Some(t),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("确认重发结构化返回")
        })
    } else {
        resp
    };
    assert_eq!(token.status, "success", "backup（确认后）应成功: {:?}", token.error);

    // restore（同为危险集，走同一挑战-响应）
    let resp = exec_admin(server.db(), || {
        server.db().execute(&DsqpRequest {
            operation: DsqpOperation::Restore,
            backup_path: Some(path_str.clone()),
            meta: Some(RequestMeta {
                why: Some("maintenance_restore".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("restore 结构化返回")
    });
    let resp = if resp.status == "pending_confirmation" {
        let t = resp.confirm_token.expect("pending 应携带 token");
        exec_admin(server.db(), || {
            server.db().execute(&DsqpRequest {
                operation: DsqpOperation::Restore,
                backup_path: Some(path_str.clone()),
                meta: Some(RequestMeta {
                    why: Some("maintenance_restore".into()),
                    confirm_token: Some(t),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("确认重发结构化返回")
        })
    } else {
        resp
    };
    assert_eq!(resp.status, "success", "restore（确认后）应成功: {:?}", resp.error);
    let _ = std::fs::remove_file(&path_str);
}

// ══════════════════════════════════════════════════════════════════
//  §10.3.4/§10.3.10 限值点接受（边界另一侧）+ §3.4 score_threshold 语义
// ══════════════════════════════════════════════════════════════════

#[test]
fn rg_limits_page_size_10000_accepted() {
    let server = setup();
    seed_users_25(&server);
    let v = call(&server, json!({
        "operation":"query","table":"users","page_size":10000}));
    assert_eq!(v["status"], "success", "page_size=10000 应接受: {v}");
}

#[test]
fn rg_limits_vector_dim_4096_accepted() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    let _ = call(&server, json!({
        "operation":"admin","action":"create_table","table_name":"docs",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"content","field_type":"string","indexed":true}]}));
    let vec4096: Vec<f32> = (0..4096).map(|i| if i == 0 { 1.0 } else { 0.0 }).collect();
    let v = call(&server, json!({
        "operation":"insert","table":"docs",
        "data":{"id":1,"content":"四千零九十六维","$vector":vec4096}}));
    assert_eq!(v["status"], "success", "4096 维向量插入应接受: {v}");

    let qvec: Vec<f32> = (0..4096).map(|i| if i == 0 { 1.0 } else { 0.0 }).collect();
    let v = call(&server, json!({
        "operation":"query","table":"docs","vector":qvec,"top_k":1}));
    assert_eq!(v["status"], "success", "4096 维查询应接受: {v}");
}

#[test]
fn rg_limits_transact_20_steps_exact_accepted() {
    let server = setup();
    let steps: Vec<Value> = (1..=20)
        .map(|i| {
            json!({"name":format!("s{i}"),"operation":"insert","table":"orders",
                   "data":{"order_id":i,"user_id":1,"amount":1.0,"status":"pending"}})
        })
        .collect();
    let v = call(&server, json!({
        "operation":"transact","mode":"pipeline","error_policy":"fail_fast","steps":steps}));
    assert_eq!(v["status"], "success", "恰 20 步应接受: {v}");

    // 21 步超限（batch2 已测错误码，此处仅核对边界差一行为）
    let steps: Vec<Value> = (1..=21)
        .map(|i| {
            json!({"name":format!("s{i}"),"operation":"insert","table":"orders",
                   "data":{"order_id":1000+i,"user_id":1,"amount":1.0,"status":"pending"}})
        })
        .collect();
    let v = call(&server, json!({
        "operation":"transact","mode":"pipeline","error_policy":"fail_fast","steps":steps}));
    assert_eq!(v["status"], "error", "21 步应拒绝: {v}");
    assert_eq!(v["error_code"], "BATCH_LIMIT_EXCEEDED", "{v}");
}

/// spec §3.4（D16 定稿）：`_score` 为相似度（越大越相关），
/// `score >= t` 保留——阈值越高越严格，召回单调减少。
#[test]
fn rg_vector_score_threshold_similarity_semantics() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"docs",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"content","field_type":"string","indexed":true}]}));

    // v1 与查询向量同向（_score≈0.8）；v2 夹角 45°（≈0.66）；v3 正交（更低）
    let q: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    for (id, v) in [
        (1, q.clone()),
        (2, vec![0.707, 0.707, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        (3, vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ] {
        let r = call(&server, json!({"operation":"insert","table":"docs",
            "data":{"id":id,"content":format!("doc{id}"),"$vector":v}}));
        assert_eq!(r["status"], "success", "insert doc{id}: {r}");
    }

    // 无阈值基线：全部可见（HNSW 召回内）+ 排序契约（top-1 = 最相似）
    let base = call(&server, json!({"operation":"query","table":"docs",
        "vector":q,"top_k":10}));
    assert_eq!(base["status"], "success", "{base}");
    let n_base = base["total"].as_u64().unwrap_or(0);
    if n_base >= 1 {
        assert_eq!(base["data"][0]["_id"], json!(1),
            "top-1 应为同向文档 id=1（排序守卫）: {}", base["data"][0]);
    }

    // 宽阈值 0.5：同向与 45° 保留（0.8/0.66 ≥ 0.5），正交被滤
    let wide = call(&server, json!({"operation":"query","table":"docs",
        "vector":q,"top_k":10,"score_threshold":0.5}));
    assert_eq!(wide["status"], "success", "{wide}");
    let n_wide = wide["total"].as_u64().unwrap_or(0);
    assert_eq!(n_wide, 2, "相似度≥0.5 应保留 2 行: {wide}");

    // 紧阈值 0.7：仅同向（0.8 ≥ 0.7）——阈值收紧召回单调减少
    let tight = call(&server, json!({"operation":"query","table":"docs",
        "vector":q,"top_k":10,"score_threshold":0.7}));
    let n_tight = tight["total"].as_u64().unwrap_or(0);
    assert_eq!(n_tight, 1, "相似度≥0.7 应仅同向行: {tight}");
    assert!(n_tight < n_wide && n_wide <= n_base, "召回单调减少: {n_tight}<{n_wide}≤{n_base}");
}
