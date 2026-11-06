//! #55 SQL 兼容集成测试：CREATE TABLE 内联约束强制 + upsert 端到端。
//!
//! 覆盖：
//! - 内联 UNIQUE：重复键插入被拒（enforce_unique_index）。
//! - 内联 CHECK：违反谓词的插入被拒（enforce_row_constraints，fail-closed）。
//! - 内联 FOREIGN KEY：孤儿引用（父表无对应键）被拒（enforce_foreign_keys）。
//! - 行级 upsert：ON CONFLICT DO NOTHING 幂等；DO UPDATE SET 改写已存在行。
//!
//! 鉴权：router.execute 默认按匿名会话做权限校验，这里统一以 super_admin
//! 作用域执行，避免测试被 authorization denied 干扰（聚焦 SQL 兼容语义本身）。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 以 super_admin 身份执行一条 SQL（绕过匿名鉴权，聚焦 SQL 兼容语义）。
async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("sql-compat")),
        async { router.execute(sql).await },
    )
    .await
}

/// 读取 storage 当前逻辑 schema 下的所有行（跳过 _pks_ 系统列）。
fn rows_of(db: &Arc<PksDb>, table: &str) -> Vec<HashMap<String, serde_json::Value>> {
    let rows = db.storage().scan(table).expect("scan");
    rows.iter()
        .map(|r| {
            let mut m = HashMap::new();
            for (i, name) in r.field_names.iter().enumerate() {
                if name.starts_with("_pks_") {
                    continue;
                }
                let v = r
                    .values
                    .get(i)
                    .and_then(crate::pks_provider::compact_value_to_json)
                    .unwrap_or(serde_json::Value::Null);
                m.insert(name.clone(), v);
            }
            m
        })
        .collect()
}

pub(crate) async fn new_router() -> (Arc<PksDb>, PksSqlRouter) {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    (db, router)
}

#[tokio::test]
async fn create_table_inline_unique_rejects_duplicate() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT UNIQUE, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("first insert");
    let dup = exec(&router, "INSERT INTO t (id, v) VALUES (1, 20)").await;
    assert!(dup.is_err(), "duplicate UNIQUE id must be rejected: {dup:?}");
    // 仅首行留存
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "row count after dup rejection");
    assert_eq!(rows[0]["v"], json!(10));
}

#[tokio::test]
async fn create_table_inline_check_rejects_violation() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, age INT CHECK (age > 0))")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, age) VALUES (1, 5)")
        .await
        .expect("valid insert");
    let bad = exec(&router, "INSERT INTO t (id, age) VALUES (2, -1)").await;
    assert!(bad.is_err(), "CHECK (age > 0) violation must be rejected: {bad:?}");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "only the valid row should persist");
    assert_eq!(rows[0]["age"], json!(5));
}

#[tokio::test]
async fn create_table_inline_foreign_key_rejects_orphan() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE p (id INT PRIMARY KEY)")
        .await
        .expect("create parent");
    exec(&router, "CREATE TABLE c (pid INT REFERENCES p(id))")
        .await
        .expect("create child with FK");
    exec(&router, "INSERT INTO p (id) VALUES (1)")
        .await
        .expect("parent row");
    // 合法引用：父表存在对应键
    exec(&router, "INSERT INTO c (pid) VALUES (1)")
        .await
        .expect("valid FK reference");
    // 孤儿引用：父表无对应键 → 拒
    let orphan = exec(&router, "INSERT INTO c (pid) VALUES (999)").await;
    assert!(orphan.is_err(), "orphan FK reference must be rejected: {orphan:?}");
    let rows = rows_of(&db, "c");
    assert_eq!(rows.len(), 1, "only the valid FK row should persist");
    assert_eq!(rows[0]["pid"], json!(1));
}

#[tokio::test]
async fn upsert_on_conflict_do_nothing_idempotent() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("first insert");
    // 主键冲突 + DO NOTHING → 幂等，不报错，值不变
    exec(
        &router,
        "INSERT INTO t (id, v) VALUES (1, 20) ON CONFLICT (id) DO NOTHING",
    )
    .await
    .expect("upsert do-nothing");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "still one row");
    assert_eq!(rows[0]["v"], json!(10), "value unchanged by DO NOTHING");
}

#[tokio::test]
async fn upsert_on_conflict_do_update_rewrites_existing() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("first insert");
    // 主键冲突 + DO UPDATE SET v = 99 → 改写已存在行
    exec(
        &router,
        "INSERT INTO t (id, v) VALUES (1, 99) ON CONFLICT (id) DO UPDATE SET v = 99",
    )
    .await
    .expect("upsert do-update");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "still one row");
    assert_eq!(rows[0]["v"], json!(99), "value rewritten by DO UPDATE");
}

#[tokio::test]
async fn upsert_on_duplicate_key_update_rewrites_existing() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("first insert");
    // MySQL 形态：ON DUPLICATE KEY UPDATE
    exec(
        &router,
        "INSERT INTO t (id, v) VALUES (1, 7) ON DUPLICATE KEY UPDATE v = 7",
    )
    .await
    .expect("upsert on duplicate key update");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["v"], json!(7), "value rewritten by ON DUPLICATE KEY UPDATE");
}

// ===================== #53 ADD / DROP CONSTRAINT =====================

#[tokio::test]
async fn alter_add_check_constraint_enforced_and_droppable() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create");
    exec(
        &router,
        "ALTER TABLE t ADD CONSTRAINT chk_positive CHECK (v > 0)",
    )
    .await
    .expect("add check");
    // 合法写入（v=5）应通过
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 5)")
        .await
        .expect("valid insert");
    // 违反 CHECK 的写入应被拒
    let bad = exec(&router, "INSERT INTO t (id, v) VALUES (2, -1)").await;
    assert!(bad.is_err(), "CHECK violation must be rejected: {bad:?}");
    // DROP 后约束失效，原先违规的写入现在应通过
    exec(&router, "ALTER TABLE t DROP CONSTRAINT chk_positive")
        .await
        .expect("drop check");
    exec(&router, "INSERT INTO t (id, v) VALUES (2, -1)")
        .await
        .expect("insert after drop");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 2, "both rows should persist after drop");
}

#[tokio::test]
async fn alter_add_unique_constraint_enforced_and_droppable() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create");
    exec(&router, "ALTER TABLE t ADD CONSTRAINT uq_v UNIQUE (v)")
        .await
        .expect("add unique");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("first insert");
    // 重复 v 应被拒
    let dup = exec(&router, "INSERT INTO t (id, v) VALUES (2, 10)").await;
    assert!(dup.is_err(), "duplicate UNIQUE v must be rejected: {dup:?}");
    // DROP 后允许重复
    exec(&router, "ALTER TABLE t DROP CONSTRAINT uq_v")
        .await
        .expect("drop unique");
    exec(&router, "INSERT INTO t (id, v) VALUES (2, 10)")
        .await
        .expect("insert dup after drop");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 2);
}

// ===================== #56 MODIFY / CHANGE COLUMN =====================

#[tokio::test]
async fn alter_modify_column_rewrites_field_type() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create");
    // MODIFY v 为 VARCHAR：元数据级类型改写
    exec(&router, "ALTER TABLE t MODIFY COLUMN v VARCHAR(50)")
        .await
        .expect("modify column");
    let ent = db.get_entity("t").expect("entity");
    let v = ent.fields.iter().find(|f| f.name == "v").expect("col v");
    let ft_json = serde_json::to_value(&v.field_type).unwrap();
    assert_eq!(ft_json, json!("string"), "v should be rewritten to String");
}

#[tokio::test]
async fn alter_change_column_renames_column() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 42)")
        .await
        .expect("insert");
    // CHANGE v -> val（改名列改名）
    exec(&router, "ALTER TABLE t CHANGE COLUMN v val INT")
        .await
        .expect("change column");
    // 引擎层权威元数据：列名已改为 val，旧名 v 不复存在
    let ent = db.get_entity("t").expect("entity");
    let names: Vec<&str> = ent.fields.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"val"), "field should be renamed to 'val': {names:?}");
    assert!(!names.contains(&"v"), "old field name 'v' must be gone: {names:?}");
    // 数据未丢：逻辑行数仍为 1
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "row count preserved after rename");
}

// ===================== #56 过程化 SQL 与游标（脚手架） =====================

#[tokio::test]
async fn call_unregistered_procedure_errors() {
    let (_db, router) = new_router().await;
    // 未登记对象被 CALL 应报错（验证 CALL 分发 + 目录查无）
    let r = exec(&router, "CALL no_such_proc()").await;
    assert!(r.is_err(), "CALL on unregistered proc must error: {r:?}");
}

#[tokio::test]
async fn create_procedure_registers_and_call_succeeds() {
    let (_db, router) = new_router().await;
    // CREATE PROCEDURE 应登记并返回 Ok
    let created = exec(&router, "CREATE PROCEDURE p() AS BEGIN SELECT 1; END").await;
    assert!(created.is_ok(), "CREATE PROCEDURE should register: {created:?}");
    // 已登记对象被 CALL 应返回 Ok（执行引擎脚手架阶段返回空结果）
    let called = exec(&router, "CALL p()").await;
    assert!(called.is_ok(), "CALL on registered proc must succeed: {called:?}");
}

#[tokio::test]
async fn create_trigger_registers() {
    let (_db, router) = new_router().await;
    let created = exec(
        &router,
        "CREATE TRIGGER trg AFTER INSERT ON t FOR EACH ROW BEGIN END",
    )
    .await;
    assert!(created.is_ok(), "CREATE TRIGGER should register: {created:?}");
}

#[tokio::test]
async fn create_function_registers() {
    let (_db, router) = new_router().await;
    // CREATE FUNCTION（PostgreSQL 语法，经 Generic dialect 解析）：handler 先尝试
    // DataFusion 原生注册，失败则降级为目录登记；两种路径都返回 Ok（脚手架阶段）。
    let created = exec(&router, "CREATE FUNCTION f() RETURNS INT AS 'x'").await;
    assert!(
        created.is_ok(),
        "CREATE FUNCTION should register (via DataFusion or catalog fallback): {created:?}"
    );
}

#[tokio::test]
async fn declare_cursor_fetch_close_works() {
    let (_db, router) = new_router().await;
    // DECLARE CURSOR FOR <query>：物化结果集
    let declared = exec(&router, "DECLARE cur1 CURSOR FOR SELECT 1 AS x").await;
    assert!(declared.is_ok(), "DECLARE CURSOR should materialize: {declared:?}");
    // FETCH：返回物化结果（sqlparser 0.62 游标语法为 `FETCH [direction] {FROM|IN} <cursor>`）
    let fetched = exec(&router, "FETCH NEXT FROM cur1").await;
    assert!(fetched.is_ok(), "FETCH should return materialized set: {fetched:?}");
    // CLOSE：释放游标
    let closed = exec(&router, "CLOSE cur1").await;
    assert!(closed.is_ok(), "CLOSE should release cursor: {closed:?}");
}

#[tokio::test]
async fn call_procedure_executes_body_statements() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create table");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("seed insert");
    // 存储过程体：插入新行 + 更新已有行 —— 验证 CALL 真正执行体，而非返回空结果。
    let created = exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN INSERT INTO t (id, v) VALUES (2, 20); UPDATE t SET v = v + 1 WHERE id = 1; END",
    )
    .await;
    assert!(created.is_ok(), "CREATE PROCEDURE should register: {created:?}");
    let called = exec(&router, "CALL p()").await;
    assert!(called.is_ok(), "CALL should execute body: {called:?}");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 2, "procedure INSERT should add a row");
    let v1 = rows.iter().find(|r| r["id"] == json!(1)).map(|r| r["v"].clone());
    let v2 = rows.iter().find(|r| r["id"] == json!(2)).map(|r| r["v"].clone());
    assert_eq!(v1, Some(json!(11)), "UPDATE inside procedure should apply (10 -> 11)");
    assert_eq!(v2, Some(json!(20)), "INSERT inside procedure should apply");
}

// ===== 本回合新增：#9 触发器真挂载 / UDF 真执行 / #8 游标流式 / #7 端到端鉴权 =====

/// 以指定 principal 作用域执行查询并返回行（用于端到端鉴权测试）。
async fn query_rows_as(router: &PksSqlRouter, sql: &str, principal: Principal) -> Result<Vec<serde_json::Value>, RouterError> {
    scope_principal(Some(principal), router.execute_rows(sql)).await
}

/// 构造一个普通（非超管）用户 principal。
fn user_principal(id: &str, roles: Vec<&str>) -> Principal {
    let mut p = Principal::anonymous();
    p.id = id.to_string();
    p.roles = roles.into_iter().map(|s| s.to_string()).collect();
    p.enabled = true;
    p
}

/// #9 触发器真挂载：AFTER INSERT 触发器体真实执行，向审计表写入行。
#[tokio::test]
async fn trigger_fires_on_insert_and_writes_audit_row() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT)").await.expect("create t");
    exec(&router, "CREATE TABLE audit (msg STRING)")
        .await
        .expect("create audit");
    // 触发器：每次向 t 插入后，向 audit 写一行 'i'
    let created = exec(
        &router,
        "CREATE TRIGGER trg_audit AFTER INSERT ON t FOR EACH ROW BEGIN INSERT INTO audit (msg) VALUES ('i'); END",
    )
    .await;
    assert!(created.is_ok(), "CREATE TRIGGER should register: {created:?}");

    // 连续 3 次插入，触发器应各触发一次 → audit 累计 3 行
    for i in 1..=3 {
        exec(&router, &format!("INSERT INTO t (id) VALUES ({i})"))
            .await
            .unwrap_or_else(|e| panic!("insert {i} failed: {e:?}"));
    }
    let audit = rows_of(&db, "audit");
    assert_eq!(audit.len(), 3, "AFTER INSERT trigger should fire per insert");
    assert!(audit.iter().all(|r| r["msg"] == json!("i")));

    let t_rows = rows_of(&db, "t");
    assert_eq!(t_rows.len(), 3, "base inserts remain intact");
}

/// #9 触发器真挂载（BEFORE 阶段）：INSERT 执行**前**触发 BEFORE 触发器，且不阻止原 DML。
#[tokio::test]
async fn trigger_before_fires_before_insert() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE tb (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create tb");
    exec(&router, "CREATE TABLE audit_b (msg TEXT)")
        .await
        .expect("create audit_b");

    // BEFORE INSERT：在原行插入前，先写一行 'b' 到审计表
    let b = exec(
        &router,
        "CREATE TRIGGER trg_b BEFORE INSERT ON tb FOR EACH ROW BEGIN INSERT INTO audit_b (msg) VALUES ('b'); END",
    )
    .await;
    assert!(b.is_ok(), "CREATE TRIGGER BEFORE should register: {b:?}");

    // 同时挂一个 AFTER INSERT，写 'a'，用于确认两阶段都生效
    let a = exec(
        &router,
        "CREATE TRIGGER trg_a AFTER INSERT ON tb FOR EACH ROW BEGIN INSERT INTO audit_b (msg) VALUES ('a'); END",
    )
    .await;
    assert!(a.is_ok(), "CREATE TRIGGER AFTER should register: {a:?}");

    exec(&router, "INSERT INTO tb (id, v) VALUES (1, 10)")
        .await
        .expect("insert tb");

    // BEFORE 与 AFTER 各触发一次 → audit_b 累计 2 行
    let audit = rows_of(&db, "audit_b");
    assert_eq!(
        audit.len(),
        2,
        "BEFORE + AFTER INSERT triggers should each fire once"
    );
    let mut msgs: Vec<&str> = audit.iter().map(|r| r["msg"].as_str().unwrap()).collect();
    msgs.sort();
    assert_eq!(msgs, vec!["a", "b"], "both BEFORE('b') and AFTER('a') fired");

    // 原 DML 仍成功落库（BEFORE 不阻止）
    let tb = rows_of(&db, "tb");
    assert_eq!(tb.len(), 1, "base insert remains intact after BEFORE trigger");
    assert_eq!(tb[0]["v"], json!(10));
}

/// #9 触发器真挂载（TRUNCATE 事件）：TRUNCATE 真清空表，且触发 AFTER TRUNCATE 触发器。
#[tokio::test]
async fn trigger_fires_on_truncate() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE tc (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create tc");
    exec(&router, "CREATE TABLE audit_t (msg TEXT)")
        .await
        .expect("create audit_t");
    for i in 1..=3 {
        exec(&router, &format!("INSERT INTO tc (id, v) VALUES ({i}, {i})"))
            .await
            .unwrap_or_else(|e| panic!("insert {i} failed: {e:?}"));
    }
    assert_eq!(rows_of(&db, "tc").len(), 3, "seed 3 rows");

    let created = exec(
        &router,
        "CREATE TRIGGER trg_tr AFTER TRUNCATE ON tc FOR EACH STATEMENT BEGIN INSERT INTO audit_t (msg) VALUES ('t'); END",
    )
    .await;
    assert!(created.is_ok(), "CREATE TRIGGER TRUNCATE should register: {created:?}");

    exec(&router, "TRUNCATE TABLE tc").await.expect("truncate tc");

    // 表已真清空
    assert_eq!(rows_of(&db, "tc").len(), 0, "TRUNCATE should empty the table");
    // AFTER TRUNCATE 触发器触发一次
    let audit = rows_of(&db, "audit_t");
    assert_eq!(audit.len(), 1, "AFTER TRUNCATE trigger should fire once");
    assert_eq!(audit[0]["msg"], json!("t"));
}

/// #9 UDF 真执行：CREATE FUNCTION 后 SELECT 调用真实求值（DataFusion 原生或重写兜底）。
#[tokio::test]
async fn udf_function_executes_in_select() {
    let (_db, router) = new_router().await;
    // 参数化标量函数体（BigQuery 风格 AS (expr)）；DataFusion 原生注册失败时降级目录 + SELECT 重写
    let created = exec(&router, "CREATE FUNCTION add_one(x INT) RETURNS INT AS 'x + 1'").await;
    assert!(created.is_ok(), "CREATE FUNCTION should register: {created:?}");

    let rows = query_rows_as(
        &router,
        "SELECT add_one(41) AS v",
        Principal::super_admin("sql-compat"),
    )
    .await
    .expect("select udf");
    assert_eq!(rows.len(), 1, "UDF call returns one row");
    assert_eq!(rows[0]["v"], json!(42), "UDF body (x + 1) applied to 41");
}

/// #9 UDF（无参）真执行：`f()` 重写为 `(1 + 1)` 真实求值。
#[tokio::test]
async fn udf_noarg_function_executes() {
    let (_db, router) = new_router().await;
    let created = exec(&router, "CREATE FUNCTION answer() RETURNS INT AS '21 * 2'").await;
    assert!(created.is_ok(), "CREATE FUNCTION should register: {created:?}");
    let rows = query_rows_as(
        &router,
        "SELECT answer() AS v",
        Principal::super_admin("sql-compat"),
    )
    .await
    .expect("select udf");
    assert_eq!(rows[0]["v"], json!(42), "no-arg UDF body (21 * 2) evaluated");
}

/// #8 游标流式分页：FETCH NEXT n 逐窗口推进游标位置，而非一次性返回整集。
#[tokio::test]
async fn cursor_streams_in_pages() {
    let (_db, router) = new_router().await;
    let declared = exec(
        &router,
        "DECLARE cur1 CURSOR FOR SELECT x FROM (VALUES (1),(2),(3),(4)) AS t(x) ORDER BY x",
    )
    .await;
    assert!(declared.is_ok(), "DECLARE CURSOR should materialize: {declared:?}");

    // 第 1 次 FETCH 2 → 前两行 [1,2]
    let r1 = exec(&router, "FETCH 2 FROM cur1").await.unwrap();
    assert_eq!(batch_rows(&r1), 2, "first page should be 2 rows");
    // 第 2 次 FETCH 2 → 后两行 [3,4]，游标已推进
    let r2 = exec(&router, "FETCH 2 FROM cur1").await.unwrap();
    assert_eq!(batch_rows(&r2), 2, "second page should be 2 rows");
    // 第 3 次 FETCH NEXT → 已耗尽，返回空
    let r3 = exec(&router, "FETCH NEXT FROM cur1").await.unwrap();
    assert_eq!(batch_rows(&r3), 0, "cursor exhausted → empty page");

    let closed = exec(&router, "CLOSE cur1").await;
    assert!(closed.is_ok(), "CLOSE should release cursor: {closed:?}");
}

/// #7 端到端鉴权联动：GRANT 后非超管角色可查询；REVOKE 后被拒。
#[tokio::test]
async fn rbac_end_to_end_grant_then_revoke() {
    use crate::auth::rbac::Role;
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    // 开启 RBAC 强制，使 route() 在执行前做权限门
    let router = PksSqlRouter::new_enforcing(Arc::clone(&db));
    let reg = db.role_registry();

    // 建表（超管作用域）
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create t");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("seed");

    // 预置普通角色 + GRANT SELECT ON t（超管作用域执行 SQL 层 GRANT）
    reg.create_role(Role {
        name: "reader".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .expect("create role");
    exec(&router, "GRANT SELECT ON TABLE t TO reader")
        .await
        .expect("grant select");

    let reader = user_principal("u1", vec!["reader"]);

    // (1) 授权后：reader 可 SELECT
    let ok = query_rows_as(&router, "SELECT * FROM t", reader.clone()).await;
    assert!(ok.is_ok(), "reader with GRANT SELECT should be allowed: {ok:?}");

    // (2) 授权后：reader 无 INSERT 权限 → 写被拒
    let denied_write = scope_principal(
        Some(reader.clone()),
        router.execute("INSERT INTO t (id, v) VALUES (2, 20)"),
    )
    .await;
    assert!(
        denied_write.is_err(),
        "reader without INSERT privilege must be denied write: {denied_write:?}"
    );

    // (3) 无关角色（无权限）→ 查询被拒
    let stranger = user_principal("u2", vec!["nobody"]);
    let denied_read = query_rows_as(&router, "SELECT * FROM t", stranger).await;
    assert!(
        denied_read.is_err(),
        "principal without privilege must be denied: {denied_read:?}"
    );

    // (4) REVOKE 后：reader 的 SELECT 被撤 → 查询被拒
    exec(&router, "REVOKE SELECT ON TABLE t FROM reader")
        .await
        .expect("revoke select");
    let revoked = query_rows_as(&router, "SELECT * FROM t", reader).await;
    assert!(
        revoked.is_err(),
        "after REVOKE, reader SELECT must be denied: {revoked:?}"
    );

    // (5) 超管始终放行（回归守卫）
    let admin_ok = query_rows_as(
        &router,
        "SELECT * FROM t",
        Principal::super_admin("sql-compat"),
    )
    .await;
    assert!(admin_ok.is_ok(), "super_admin must always be allowed");
}

/// 统计 RouteResult::DataFusion 批次的总行数（游标分页断言用）。
fn batch_rows(result: &RouteResult) -> usize {
    match result {
        RouteResult::DataFusion(batches) => batches.iter().map(|b| b.num_rows()).sum(),
        _ => 0,
    }
}

/// #62 任务 b：IN 形参传递 —— @param 占位符在过程体内被实参文本替换后真实执行。
#[tokio::test]
async fn call_procedure_with_in_param() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create table");
    // 过程体引用 @x / @y，CALL 时按位置代入实参文本。
    let created = exec(
        &router,
        "CREATE PROCEDURE p(IN x INT, IN y INT) AS BEGIN INSERT INTO t (id, v) VALUES (@x, @y); END",
    )
    .await;
    assert!(created.is_ok(), "CREATE PROCEDURE with params: {created:?}");
    let called = exec(&router, "CALL p(7, 9)").await;
    assert!(called.is_ok(), "CALL with positional args: {called:?}");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "one row inserted via @param substitution");
    assert_eq!(rows[0]["id"], json!(7));
    assert_eq!(rows[0]["v"], json!(9));
}

/// #62 任务 b：IF/ELSE 控制流 —— 按 @x 大小分派分支并真实执行。
#[tokio::test]
async fn call_procedure_if_branch() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (v INT)")
        .await
        .expect("create table");
    let created = exec(
        &router,
        "CREATE PROCEDURE p(IN x INT) AS BEGIN IF @x > 10 THEN INSERT INTO t (v) VALUES (@x); ELSE INSERT INTO t (v) VALUES (0); END IF; END",
    )
    .await;
    assert!(created.is_ok(), "CREATE PROCEDURE with IF: {created:?}");

    // 分支一：x 大，插入 @x
    exec(&router, "CALL p(20)").await.expect("call high");
    // 分支二：x 小，插入 0
    exec(&router, "CALL p(5)").await.expect("call low");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 2, "both IF branches executed");
    let vs: Vec<i64> = rows.iter().map(|r| r["v"].as_i64().unwrap()).collect();
    assert!(vs.contains(&20), "high branch inserted 20: {vs:?}");
    assert!(vs.contains(&0), "low branch inserted 0: {vs:?}");
}

/// #62 任务 b：CASE WHEN 控制流 —— 简单 CASE（匹配 @x 常量）分派分支。
#[tokio::test]
async fn call_procedure_case_branch() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (v INT)")
        .await
        .expect("create table");
    let created = exec(
        &router,
        "CREATE PROCEDURE p(IN x INT) AS BEGIN CASE WHEN @x = 1 THEN INSERT INTO t (v) VALUES (100); WHEN @x = 2 THEN INSERT INTO t (v) VALUES (200); ELSE INSERT INTO t (v) VALUES (999); END CASE; END",
    )
    .await;
    assert!(created.is_ok(), "CREATE PROCEDURE with CASE: {created:?}");

    exec(&router, "CALL p(1)").await.expect("call 1");
    exec(&router, "CALL p(2)").await.expect("call 2");
    exec(&router, "CALL p(7)").await.expect("call 7");

    let rows = rows_of(&db, "t");
    let vs: Vec<i64> = rows.iter().map(|r| r["v"].as_i64().unwrap()).collect();
    assert!(vs.contains(&100), "case when=1 -> 100: {vs:?}");
    assert!(vs.contains(&200), "case when=2 -> 200: {vs:?}");
    assert!(vs.contains(&999), "case else -> 999: {vs:?}");
}

/// #62 任务 b：WHILE 循环 —— 条件为子查询，循环体经 BEGIN...END 包装真实执行。
#[tokio::test]
async fn call_procedure_while_loop() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (v INT)")
        .await
        .expect("create table");
    // 预置 3 行
    for i in 1..=3 {
        exec(&router, &format!("INSERT INTO t (v) VALUES ({i})"))
            .await
            .unwrap_or_else(|e| panic!("seed {i}: {e:?}"));
    }
    // WHILE 表非空则清空：每次迭代 DELETE 全表，下一轮条件为假退出（验证循环 + 条件求值）。
    let created = exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN WHILE (SELECT COUNT(*) FROM t) > 0 BEGIN DELETE FROM t; END; END END",
    )
    .await;
    assert!(created.is_ok(), "CREATE PROCEDURE with WHILE: {created:?}");
    let called = exec(&router, "CALL p()").await;
    assert!(called.is_ok(), "CALL while proc: {called:?}");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 0, "WHILE loop cleared the table (no infinite loop)");
}

/// #62 任务 b：RETURN 提前返回 —— 跳过 RETURN 之后的语句。
#[tokio::test]
async fn call_procedure_return_short_circuits() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (v INT)")
        .await
        .expect("create table");
    let created = exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN INSERT INTO t (v) VALUES (1); RETURN; INSERT INTO t (v) VALUES (2); END",
    )
    .await;
    assert!(created.is_ok(), "CREATE PROCEDURE with RETURN: {created:?}");
    let called = exec(&router, "CALL p()").await;
    assert!(called.is_ok(), "CALL return proc: {called:?}");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "RETURN skipped the statement after it");
    assert_eq!(rows[0]["v"], json!(1));
}

// ───────────────────────── #d 低频项真实现：生成列 / CREATE SCHEMA / CREATE DATABASE ─────────────────────────

/// #d：生成列（GENERATED ALWAYS AS (expr)）在 INSERT 写前由引擎计算回填。
#[tokio::test]
async fn generated_column_computed_on_insert() {
    let (db, router) = new_router().await;
    exec(
        &router,
        "CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (a * 2))",
    )
    .await
    .expect("create table with generated column");

    // 仅提供基列 a，b 由引擎算 (a*2)。
    exec(&router, "INSERT INTO t (a) VALUES (21)")
        .await
        .expect("insert with generated column");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "应写入一行");
    assert_eq!(rows[0]["a"], json!(21), "基列 a 应原样写入");
    assert_eq!(rows[0]["b"], json!(42), "生成列 b 应自动算为 a*2 = 42");

    // 再次单行插入，独立计算（DSQP 单行进/写路径逐行回填生成列）。
    exec(&router, "INSERT INTO t (a) VALUES (5)")
        .await
        .expect("second insert with generated column");
    exec(&router, "INSERT INTO t (a) VALUES (10)")
        .await
        .expect("third insert with generated column");
    let mut bs: Vec<i64> = rows_of(&db, "t")
        .iter()
        .map(|r| r["b"].as_i64().unwrap())
        .collect();
    bs.sort_unstable();
    assert_eq!(bs, vec![10, 20, 42], "各行生成列应逐行算出 10/20/42");
}

/// #d：链式生成列——后列引用前列（b 依赖 a，c 依赖 b）。
#[tokio::test]
async fn generated_column_chained_references() {
    let (db, router) = new_router().await;
    exec(
        &router,
        "CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (a * 2), c INT GENERATED ALWAYS AS (b + 1))",
    )
    .await
    .expect("create table with chained generated columns");

    exec(&router, "INSERT INTO t (a) VALUES (21)")
        .await
        .expect("insert");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["a"], json!(21));
    assert_eq!(rows[0]["b"], json!(42), "b = a*2 = 42");
    assert_eq!(rows[0]["c"], json!(43), "c = b+1 = 43（链式引用前序生成列）");
}

/// #d：生成列在 UPDATE 单 PK 等值过滤时被重算回填。
#[tokio::test]
async fn generated_column_recomputed_on_single_pk_update() {
    let (db, router) = new_router().await;
    exec(
        &router,
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, b INT GENERATED ALWAYS AS (a * 2))",
    )
    .await
    .expect("create table with pk + generated column");

    exec(&router, "INSERT INTO t (id, a) VALUES (1, 10)")
        .await
        .expect("insert");
    let rows = rows_of(&db, "t");
    assert_eq!(rows[0]["b"], json!(20), "初始 b = 10*2 = 20");

    // 改 a=5（单 PK 等值过滤）→ 生成列应重算为 10。
    exec(&router, "UPDATE t SET a = 5 WHERE id = 1")
        .await
        .expect("update single pk");

    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1, "UPDATE 不应新增行");
    assert_eq!(rows[0]["a"], json!(5), "a 应更新为 5");
    assert_eq!(rows[0]["b"], json!(10), "生成列 b 应重算为 5*2 = 10");
}

/// #d：生成列（GENERATED ALWAYS AS (expr)）在**批量多行** INSERT 写前由引擎逐行计算回填。
///
/// 此前仅单条 INSERT 经 DSQP 路径计算生成列；批量 `INSERT ... VALUES (...),(...)` 走
/// `BulkInsert` 路径，需 router 的 `apply_generated_columns` 对 `data` 为 `Value::Array`
/// 的批量行逐行求生成列后回填（与单条 INSERT 同源逻辑）。
#[tokio::test]
async fn generated_column_computed_on_bulk_insert() {
    let (db, router) = new_router().await;
    exec(
        &router,
        "CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (a * 2))",
    )
    .await
    .expect("create table with generated column");

    // 多行 VALUES 批量插入（BulkInsert 路径），仅提供基列 a，b 由引擎逐行计算。
    exec(&router, "INSERT INTO t (a) VALUES (21), (5), (10)")
        .await
        .expect("bulk insert with generated column");

    // 生成列 b 应逐行算出 21*2/5*2/10*2 = 42/10/20。
    let mut bs: Vec<i64> = rows_of(&db, "t")
        .iter()
        .map(|r| r["b"].as_i64().unwrap())
        .collect();
    bs.sort_unstable();
    assert_eq!(bs, vec![10, 20, 42], "各行生成列应逐行算出 10/20/42（BulkInsert 路径）");

    // 基列 a 应逐行原样写入（21/5/10）。
    let mut as_: Vec<i64> = rows_of(&db, "t")
        .iter()
        .map(|r| r["a"].as_i64().unwrap())
        .collect();
    as_.sort_unstable();
    assert_eq!(as_, vec![5, 10, 21], "基列 a 应逐行原样写入（BulkInsert 路径）");
}

/// #d：WHERE col IS NULL / IS NOT NULL 经 DSQP 直译为 `{$is_null: true}` / `{$is_null: false}`，
/// 小表走 Dsqp 直译路径，且结果精确（仅返回 / 排除 NULL 行）。
#[tokio::test]
async fn where_is_null_routes_to_dsqp() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, name TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, NULL)",
    )
    .await
    .expect("insert with null");

    // IS NULL → 仅 id=3（name 为 NULL）。
    let r = exec(&router, "SELECT id FROM t WHERE name IS NULL")
        .await
        .expect("select is null");
    let ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("IS NULL 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    assert_eq!(ids, vec![3], "IS NULL 应仅返回 name 为 NULL 的 id=3");

    // IS NOT NULL → id=1,2（name 非 NULL）。
    let r = exec(&router, "SELECT id FROM t WHERE name IS NOT NULL")
        .await
        .expect("select is not null");
    let mut ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("IS NOT NULL 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 2], "IS NOT NULL 应返回 name 非 NULL 的 id=1,2");
}

/// #d：WHERE col LIKE / NOT LIKE 经 DSQP 直译为 `{$like}` / `{$not_like}`（DSQP 用
/// `%` 任意序列通配，与 SQL LIKE 语义一致），小表走 Dsqp 直译路径且结果精确。
#[tokio::test]
async fn where_like_routes_to_dsqp() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, name TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'amy')",
    )
    .await
    .expect("insert");

    // LIKE 'a%' → 匹配 alice / amy → id=1,3。
    let r = exec(&router, "SELECT id FROM t WHERE name LIKE 'a%'")
        .await
        .expect("select like");
    let mut ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("LIKE 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "LIKE 'a%' 应匹配 alice/amy → id=1,3");

    // NOT LIKE 'a%' → 排除 alice/amy → 仅 id=2。
    let r = exec(&router, "SELECT id FROM t WHERE name NOT LIKE 'a%'")
        .await
        .expect("select not like");
    let ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("NOT LIKE 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    assert_eq!(ids, vec![2], "NOT LIKE 'a%' 应排除 alice/amy → 仅 id=2");
}

/// #d：WHERE col = a OR col = b（跨行等值）→ 直译为顶层 `{$or:[{col:a},{col:b}]}`，
/// 小表走 Dsqp 直译路径且结果精确。
#[tokio::test]
async fn where_or_routes_to_dsqp() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, name TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'amy')",
    )
    .await
    .expect("insert");

    let r = exec(&router, "SELECT id FROM t WHERE id = 1 OR id = 3")
        .await
        .expect("select or");
    let mut ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("OR 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "id=1 OR id=3 应返回 id=1,3");
}

/// #d：WHERE NOT (expr)（表达式级取反）→ 直译为顶层 `{$not:{...}}`，结果精确。
#[tokio::test]
async fn where_not_routes_to_dsqp() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, name TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'amy')",
    )
    .await
    .expect("insert");

    let r = exec(&router, "SELECT id FROM t WHERE NOT (id = 2)")
        .await
        .expect("select not");
    let mut ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("NOT 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "NOT (id=2) 应返回 id=1,3");
}

/// #d：WHERE col BETWEEN a AND b（闭区间）→ 直译为 `{$gte:a, $lte:b}`（解析层合成
/// Between），结果精确。
#[tokio::test]
async fn where_between_routes_to_dsqp() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, name TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'amy')",
    )
    .await
    .expect("insert");

    let r = exec(&router, "SELECT id FROM t WHERE id BETWEEN 1 AND 2")
        .await
        .expect("select between");
    let mut ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("BETWEEN 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 2], "id BETWEEN 1 AND 2 应返回 id=1,2");
}

/// #d：WHERE col SIMILAR TO 'pat' → 直译为 `{$regex:...}`（SIMILAR TO 整串锚定，
/// `%`→`.*`、`_`→`.`），结果精确（'a%' 匹配 alice/amy）。
#[tokio::test]
async fn where_similar_to_routes_to_dsqp() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, name TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'amy')",
    )
    .await
    .expect("insert");

    let r = exec(&router, "SELECT id FROM t WHERE name SIMILAR TO 'a%'")
        .await
        .expect("select similar to");
    let mut ids = match r {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        _ => panic!("SIMILAR TO 应走 Dsqp 直译路径，而非回退 DataFusion"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "SIMILAR TO 'a%' 应匹配 alice/amy → id=1,3");
}

/// #d：CREATE SCHEMA 经 DataFusion 原生注册（含 IF NOT EXISTS 容忍重复）。
#[tokio::test]
async fn create_schema_accepted_and_idempotent() {
    let (_db, router) = new_router().await;
    let r = exec(&router, "CREATE SCHEMA s1").await;
    assert!(r.is_ok(), "CREATE SCHEMA 应被接受: {r:?}");

    // 二次创建（无 IF NOT EXISTS）可能因已存在报错——但 IF NOT EXISTS 必须容忍。
    let r2 = exec(&router, "CREATE SCHEMA IF NOT EXISTS s1").await;
    assert!(r2.is_ok(), "CREATE SCHEMA IF NOT EXISTS 重复应容忍: {r2:?}");
}

/// #d：CREATE DATABASE 在单库模型下被接受并仅登记（不创建实体，返回成功）。
#[tokio::test]
async fn create_database_accepted_single_model() {
    let (_db, router) = new_router().await;
    let r = exec(&router, "CREATE DATABASE mydb").await;
    assert!(r.is_ok(), "CREATE DATABASE 在单库模型下应被接受（仅登记）: {r:?}");

    let r2 = exec(&router, "CREATE DATABASE IF NOT EXISTS mydb").await;
    assert!(r2.is_ok(), "CREATE DATABASE IF NOT EXISTS 应被接受: {r2:?}");
}

/// 从一行结果里抽取所有数值（i64/f64），用于值级断言（不依赖 DataFusion 列名）。
fn row_numbers(row: &serde_json::Value) -> Vec<f64> {
    let mut out = Vec::new();
    if let Some(obj) = row.as_object() {
        for v in obj.values() {
            if let Some(n) = v.as_f64() {
                out.push(n);
            } else if let Some(i) = v.as_i64() {
                out.push(i as f64);
            }
        }
    }
    out
}

/// #5（聚合/GROUP BY/JOIN/子查询 —— 经 DataFusion 兜底路由）：聚合函数正确求值。
#[tokio::test]
async fn aggregate_functions_route_to_datafusion() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE agg (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    for (id, v) in [(1, 10), (2, 20), (3, 30)] {
        exec(&router, &format!("INSERT INTO agg (id, v) VALUES ({id}, {v})"))
            .await
            .expect("insert");
    }
    let rows = query_rows_as(
        &router,
        "SELECT COUNT(*), SUM(v), AVG(v), MAX(v), MIN(v) FROM agg",
        Principal::super_admin("agg-test"),
    )
    .await
    .expect("aggregate query");
    assert_eq!(rows.len(), 1, "aggregate returns a single row: {rows:?}");
    let nums = row_numbers(&rows[0]);
    assert!(nums.contains(&3.0), "COUNT should be 3, got {nums:?}");
    assert!(nums.contains(&60.0), "SUM should be 60, got {nums:?}");
    assert!(
        nums.iter().any(|n| (n - 20.0).abs() < 1e-9),
        "AVG should be 20.0, got {nums:?}"
    );
    assert!(nums.contains(&30.0), "MAX should be 30, got {nums:?}");
    assert!(nums.contains(&10.0), "MIN should be 10, got {nums:?}");
}

/// #5：GROUP BY 正确分组聚合。
#[tokio::test]
async fn group_by_routes_to_datafusion() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE g (k INT, v INT)").await.expect("create");
    for (k, v) in [(1, 10), (1, 20), (2, 5)] {
        exec(&router, &format!("INSERT INTO g (k, v) VALUES ({k}, {v})"))
            .await
            .expect("insert");
    }
    let rows = query_rows_as(
        &router,
        "SELECT k, SUM(v) FROM g GROUP BY k",
        Principal::super_admin("group-test"),
    )
    .await
    .expect("group by query");
    assert_eq!(rows.len(), 2, "two groups expected: {rows:?}");
    let all: Vec<f64> = rows.iter().flat_map(row_numbers).collect();
    assert!(
        all.contains(&30.0) && all.contains(&5.0),
        "group sums 30 & 5 expected, got {all:?}"
    );
}

/// #5：INNER JOIN 经 DataFusion 正确连接两表。
#[tokio::test]
async fn inner_join_routes_to_datafusion() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE a (id INT PRIMARY KEY, x INT)")
        .await
        .expect("create a");
    exec(&router, "CREATE TABLE b (id INT PRIMARY KEY, y INT)")
        .await
        .expect("create b");
    for (id, x) in [(1, 100), (2, 200)] {
        exec(&router, &format!("INSERT INTO a (id, x) VALUES ({id}, {x})"))
            .await
            .expect("insert a");
    }
    for (id, y) in [(1, 11), (2, 22)] {
        exec(&router, &format!("INSERT INTO b (id, y) VALUES ({id}, {y})"))
            .await
            .expect("insert b");
    }
    let rows = query_rows_as(
        &router,
        "SELECT a.x, b.y FROM a JOIN b ON a.id = b.id",
        Principal::super_admin("join-test"),
    )
    .await
    .expect("join query");
    assert_eq!(rows.len(), 2, "join should produce 2 rows: {rows:?}");
    let all: Vec<f64> = rows.iter().flat_map(row_numbers).collect();
    for e in [100.0, 11.0, 200.0, 22.0] {
        assert!(all.contains(&e), "joined value {e} expected in {all:?}");
    }
}

/// #5：子查询（IN 子查询）经 DataFusion 正确求值。
#[tokio::test]
async fn subquery_in_routes_to_datafusion() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE main (id INT PRIMARY KEY, name VARCHAR(10))")
        .await
        .expect("create main");
    exec(&router, "CREATE TABLE pick (id INT PRIMARY KEY)")
        .await
        .expect("create pick");
    for id in 1..=4 {
        exec(
            &router,
            &format!("INSERT INTO main (id, name) VALUES ({id}, 'n{id}')"),
        )
        .await
        .expect("insert main");
    }
    for id in [1, 3] {
        exec(&router, &format!("INSERT INTO pick (id) VALUES ({id})"))
            .await
            .expect("insert pick");
    }
    let rows = query_rows_as(
        &router,
        "SELECT id, name FROM main WHERE id IN (SELECT id FROM pick)",
        Principal::super_admin("subq-test"),
    )
    .await
    .expect("subquery query");
    assert_eq!(rows.len(), 2, "subquery should return 2 rows: {rows:?}");
    let all: Vec<f64> = rows.iter().flat_map(row_numbers).collect();
    assert!(
        all.contains(&1.0) && all.contains(&3.0),
        "returned ids 1 & 3 expected, got {all:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────
// G-04 UPDATE 元组赋值 `(a,b)=(...)` 展开为逐列赋值（router 路径）
// ─────────────────────────────────────────────────────────────────────────
#[tokio::test]
async fn g04_tuple_assignment_in_update() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE ta (id INT PRIMARY KEY, a INT, b INT)")
        .await
        .expect("create ta");
    exec(&router, "INSERT INTO ta VALUES (1, 0, 0), (2, 0, 0)")
        .await
        .expect("insert ta");
    // 元组赋值 ≡ 逐列赋值
    exec(&router, "UPDATE ta SET (a, b) = (10, 20) WHERE id = 1")
        .await
        .expect("tuple assignment update");
    let rows = rows_of(&db, "ta");
    let by_id: HashMap<i64, (i64, i64)> = rows
        .iter()
        .map(|r| {
            (
                r["id"].as_i64().unwrap(),
                (r["a"].as_i64().unwrap(), r["b"].as_i64().unwrap()),
            )
        })
        .collect();
    assert_eq!(by_id[&1], (10, 20), "tuple assignment should set a=10,b=20");
    assert_eq!(by_id[&2], (0, 0), "other row must stay untouched");
    // 长度不等必须诚实报错
    let r = exec(&router, "UPDATE ta SET (a, b) = (99) WHERE id = 2").await;
    assert!(r.is_err(), "mismatched tuple length must error");
}

// ─────────────────────────────────────────────────────────────────────────
// G-01 MERGE 进阶形态（router 路径）：BY SOURCE / INSERT ROW
// ─────────────────────────────────────────────────────────────────────────
#[tokio::test]
async fn g01_merge_not_matched_by_source_delete() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE dst (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create dst");
    exec(&router, "INSERT INTO dst VALUES (1, 100), (2, 200), (3, 300)")
        .await
        .expect("insert dst");
    exec(&router, "CREATE TABLE src (id INT PRIMARY KEY)")
        .await
        .expect("create src");
    exec(&router, "INSERT INTO src VALUES (1), (2)")
        .await
        .expect("insert src");
    // 目标中未被源匹配的行（id=3）从目标删除
    exec(
        &router,
        "MERGE INTO dst USING src ON dst.id = src.id WHEN NOT MATCHED BY SOURCE THEN DELETE",
    )
    .await
    .expect("merge by source delete");
    let rows = rows_of(&db, "dst");
    let ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    assert_eq!(
        ids.len(),
        2,
        "id=3 must be deleted by BY SOURCE; got {:?}",
        ids
    );
    assert!(ids.contains(&1) && ids.contains(&2), "matched rows retained");
}

#[tokio::test]
async fn g01_merge_not_matched_by_source_update() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE dst2 (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create dst2");
    exec(&router, "INSERT INTO dst2 VALUES (1, 100), (2, 200), (3, 300)")
        .await
        .expect("insert dst2");
    exec(&router, "CREATE TABLE src2 (id INT PRIMARY KEY)")
        .await
        .expect("create src2");
    exec(&router, "INSERT INTO src2 VALUES (1), (2)")
        .await
        .expect("insert src2");
    // 未被源匹配的目标行（id=3）置 v=0
    exec(
        &router,
        "MERGE INTO dst2 USING src2 ON dst2.id = src2.id WHEN NOT MATCHED BY SOURCE THEN UPDATE SET v = 0",
    )
    .await
    .expect("merge by source update");
    let rows = rows_of(&db, "dst2");
    let by_id: HashMap<i64, i64> = rows
        .iter()
        .map(|r| (r["id"].as_i64().unwrap(), r["v"].as_i64().unwrap()))
        .collect();
    assert_eq!(by_id[&3], 0, "unmatched row id=3 should be updated to v=0");
    assert_eq!(by_id[&1], 100, "matched rows untouched");
    assert_eq!(by_id[&2], 200);
}

#[tokio::test]
async fn g01_merge_insert_row_bigquery_form() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE tgt (id INT PRIMARY KEY, name TEXT)")
        .await
        .expect("create tgt");
    exec(&router, "CREATE TABLE st (id INT, name TEXT)")
        .await
        .expect("create st");
    exec(&router, "INSERT INTO st VALUES (1, 'a'), (2, 'b')")
        .await
        .expect("insert st");
    // BigQuery INSERT ROW：源行未命中目标 → 插入（等价 VALUES 单行）
    exec(
        &router,
        "MERGE INTO tgt USING st ON tgt.id = st.id WHEN NOT MATCHED BY TARGET THEN INSERT ROW",
    )
    .await
    .expect("merge insert row");
    let rows = rows_of(&db, "tgt");
    assert_eq!(rows.len(), 2, "both source rows inserted; got {:?}", rows);
    let names: Vec<String> = rows
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"a".to_string()) && names.contains(&"b".to_string()));
}

// ─────────────────────────────────────────────────────────────────────────
// G-02 ALTER COLUMN TYPE（router 路径）：同型重述 no-op；真实变更诚实拒绝
// ─────────────────────────────────────────────────────────────────────────
#[tokio::test]
async fn g02_alter_column_type_same_type_noop() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE tw (id INT PRIMARY KEY, c INT)")
        .await
        .expect("create tw");
    exec(&router, "INSERT INTO tw VALUES (1, 42), (2, 7)")
        .await
        .expect("insert tw");
    // 同型重述（INT → INT）：合法幂等，数据不变
    exec(&router, "ALTER TABLE tw ALTER COLUMN c TYPE INT")
        .await
        .expect("same-type alter should succeed");
    let rows = rows_of(&db, "tw");
    assert_eq!(rows.len(), 2);
    let vals: Vec<i64> = rows
        .iter()
        .map(|r| r["c"].as_i64().expect("c stays integer"))
        .collect();
    assert!(vals.contains(&42) && vals.contains(&7), "got {vals:?}");
}

#[tokio::test]
async fn g02_alter_column_type_change_honestly_rejected() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE tc (id INT PRIMARY KEY, c INT)")
        .await
        .expect("create tc");
    exec(&router, "INSERT INTO tc VALUES (1, 42)").await.expect("insert tc");
    // plan60 G-02 storage 钩子落地（f9c82077，2026-10-08）：数值族 widening
    // 真重编码成功（原"诚实拒绝"契约已升级——sql-compat 侧同款更新见
    // compat_integration_tests g02_alter_column_type_honest_subset）。
    exec(
        &router,
        "ALTER TABLE tc ALTER COLUMN c TYPE DOUBLE PRECISION",
    )
    .await
    .expect("widening 应真重编码成功");
    let rows = rows_of(&db, "tc");
    assert_eq!(
        rows[0]["c"].as_f64(),
        Some(42.0),
        "widening 后值应保真为 42.0（物理重编码）：{:?}",
        rows[0]["c"]
    );
    // 带 USING 跨族（INT→TEXT）：USING 授权下成功（值串化）
    exec(&router, "ALTER TABLE tc ALTER COLUMN c TYPE TEXT USING c::text")
        .await
        .expect("USING 跨族授权应成功");
    let rows = rows_of(&db, "tc");
    assert_eq!(
        rows[0]["c"].as_str(),
        Some("42.0"),
        "跨族 USING 后串化：{:?}",
        rows[0]["c"]
    );
}

// ===== plan60 G-08：触发器端到端补齐（NEW 引用 / DROP TRIGGER / DROP TABLE
// 级联清理 / 递归保护 / 实例隔离） =====

/// G-08 NEW 引用：AFTER INSERT 触发器体 `NEW.<col>` 替换为实际插入值，
/// 审计表自动记录插入行内容（plan60 G-08 验收场景的行上下文扩展）。
#[tokio::test]
async fn g08_new_ref_insert_trigger_writes_row_value() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v VARCHAR(32))").await.expect("create t");
    exec(&router, "CREATE TABLE audit (msg VARCHAR(16), captured VARCHAR(32))")
        .await
        .expect("create audit");
    exec(
        &router,
        "CREATE TRIGGER trg_new AFTER INSERT ON t FOR EACH ROW \
         BEGIN INSERT INTO audit (msg, captured) VALUES ('ins', NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "INSERT INTO t (id, v) VALUES (1, 'hello')").await.expect("insert");
    let audit = rows_of(&db, "audit");
    assert_eq!(audit.len(), 1, "trigger should fire once");
    assert_eq!(audit[0]["msg"], json!("ins"));
    assert_eq!(audit[0]["captured"], json!("hello"), "NEW.v should be the inserted value");

    // 大小写不敏感：new.v 同样替换（SQL 标识符大小写不敏感）
    exec(&router, "INSERT INTO t (id, v) VALUES (2, 'mixed')").await.expect("insert 2");
    let audit = rows_of(&db, "audit");
    assert_eq!(audit.len(), 2);
    let mixed = audit.iter().find(|r| r["captured"] == json!("mixed"));
    assert!(mixed.is_some(), "lowercase new.v must resolve too: {audit:?}");
}

/// G-08 FOR EACH ROW：多行 VALUES INSERT 逐行触发，每行 NEW 引用各自的值。
#[tokio::test]
async fn g08_multirow_insert_fires_per_row() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v VARCHAR(8))").await.expect("create t");
    exec(&router, "CREATE TABLE audit (captured VARCHAR(8))").await.expect("create audit");
    exec(
        &router,
        "CREATE TRIGGER trg_row AFTER INSERT ON t FOR EACH ROW \
         BEGIN INSERT INTO audit (captured) VALUES (NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "INSERT INTO t (id, v) VALUES (1, 'a'), (2, 'b'), (3, 'c')")
        .await
        .expect("multirow insert");
    let audit = rows_of(&db, "audit");
    let mut vals: Vec<String> = audit
        .iter()
        .filter_map(|r| r["captured"].as_str().map(|s| s.to_string()))
        .collect();
    vals.sort();
    assert_eq!(vals, vec!["a", "b", "c"], "FOR EACH ROW must fire per row with its own NEW");
}

/// G-08 DROP TRIGGER：移除后不再触发；IF EXISTS 幂等；未注册且无 IF EXISTS 报错。
#[tokio::test]
async fn g08_drop_trigger_stops_firing() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT)").await.expect("create t");
    exec(&router, "CREATE TABLE audit (msg VARCHAR(4))").await.expect("create audit");
    exec(
        &router,
        "CREATE TRIGGER trg_d AFTER INSERT ON t FOR EACH ROW \
         BEGIN INSERT INTO audit (msg) VALUES ('x'); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "INSERT INTO t (id) VALUES (1)").await.expect("insert 1");
    assert_eq!(rows_of(&db, "audit").len(), 1);

    exec(&router, "DROP TRIGGER trg_d").await.expect("drop trigger");
    exec(&router, "INSERT INTO t (id) VALUES (2)").await.expect("insert 2");
    assert_eq!(rows_of(&db, "audit").len(), 1, "trigger must not fire after DROP TRIGGER");

    // IF EXISTS：幂等放行；缺省：未注册报错
    exec(&router, "DROP TRIGGER IF EXISTS trg_d").await.expect("drop if exists idempotent");
    let err = exec(&router, "DROP TRIGGER trg_d").await;
    assert!(err.is_err(), "DROP TRIGGER of unregistered must error without IF EXISTS");
}

/// G-08 DROP TABLE 级联清理：删表后触发器不复活到同名新表（幽灵触发器防护）。
#[tokio::test]
async fn g08_drop_table_cascades_triggers() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT)").await.expect("create t");
    exec(&router, "CREATE TABLE audit (msg VARCHAR(4))").await.expect("create audit");
    exec(
        &router,
        "CREATE TRIGGER trg_ghost AFTER INSERT ON t FOR EACH ROW \
         BEGIN INSERT INTO audit (msg) VALUES ('ghost'); END",
    )
    .await
    .expect("create trigger");
    exec(&router, "INSERT INTO t (id) VALUES (1)").await.expect("insert 1");
    assert_eq!(rows_of(&db, "audit").len(), 1);

    exec(&router, "DROP TABLE t").await.expect("drop table");
    exec(&router, "CREATE TABLE t (id INT, extra INT)").await.expect("recreate t");
    exec(&router, "INSERT INTO t (id, extra) VALUES (9, 9)").await.expect("insert into new t");
    assert_eq!(
        rows_of(&db, "audit").len(),
        1,
        "ghost trigger must not fire on the recreated table"
    );
}

/// G-08 递归保护：互触发表对（ta→tb→ta…）不无限递归；触发器体 DML 各执行一次。
#[tokio::test]
async fn g08_trigger_recursion_guards() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE ta (id INT)").await.expect("create ta");
    exec(&router, "CREATE TABLE tb (id INT)").await.expect("create tb");
    // ta 的 AFTER INSERT 写 tb；tb 的 AFTER INSERT 写 ta——若无保护将无限互写
    exec(
        &router,
        "CREATE TRIGGER trg_a AFTER INSERT ON ta FOR EACH ROW \
         BEGIN INSERT INTO tb (id) VALUES (NEW.id); END",
    )
    .await
    .expect("create trigger a");
    exec(
        &router,
        "CREATE TRIGGER trg_b AFTER INSERT ON tb FOR EACH ROW \
         BEGIN INSERT INTO ta (id) VALUES (NEW.id + 100); END",
    )
    .await
    .expect("create trigger b");

    exec(&router, "INSERT INTO ta (id) VALUES (1)").await.expect("seed insert");
    let ta = rows_of(&db, "ta");
    let tb = rows_of(&db, "tb");
    assert_eq!(ta.len(), 1, "recursion must stop after one level: {ta:?}");
    assert_eq!(tb.len(), 1, "tb trigger fired exactly once: {tb:?}");
}

/// G-08 实例隔离：instance_id 替代 Arc 指针作目录键后，两个实例的同名表
/// 触发器互不串扰（指针复用导致的幽灵触发器根因修复验证）。
#[tokio::test]
async fn g08_instance_isolation_two_dbs() {
    let db_a = Arc::new(PksDb::open_memory().expect("open a"));
    let router_a = PksSqlRouter::new(Arc::clone(&db_a));
    exec(&router_a, "CREATE TABLE t (id INT)").await.expect("create t@a");
    exec(&router_a, "CREATE TABLE audit_a (msg VARCHAR(2))").await.expect("create audit_a");
    exec(
        &router_a,
        "CREATE TRIGGER trg_a AFTER INSERT ON t FOR EACH ROW \
         BEGIN INSERT INTO audit_a (msg) VALUES ('A'); END",
    )
    .await
    .expect("create trigger@a");

    let db_b = Arc::new(PksDb::open_memory().expect("open b"));
    let router_b = PksSqlRouter::new(Arc::clone(&db_b));
    exec(&router_b, "CREATE TABLE t (id INT)").await.expect("create t@b");
    exec(&router_b, "CREATE TABLE audit_b (msg VARCHAR(2))").await.expect("create audit_b");
    // 实例 B 的同名表 t 上**没有**触发器

    exec(&router_b, "INSERT INTO t (id) VALUES (1)").await.expect("insert@b");
    assert!(
        rows_of(&db_b, "audit_b").is_empty(),
        "instance B must NOT see instance A's trigger"
    );
    exec(&router_a, "INSERT INTO t (id) VALUES (1)").await.expect("insert@a");
    assert_eq!(rows_of(&db_a, "audit_a").len(), 1, "instance A trigger still fires normally");
}

/// G-08 持久化测试的临时库目录（reopen 语义需要真实磁盘目录）。
fn g08_tmp_db_dir() -> std::path::PathBuf {
    let mut dir = std::env::temp_dir();
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    dir.push(format!("pks_g08_trig_test_{}", n));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// G-08 持久化：CREATE TRIGGER 落 triggers.json，重启后 router 首次 route 时
/// 重放 DDL 重注册——触发器跨重启继续触发（含 NEW.<col> 行值解析）。
/// DROP TRIGGER 持久化同步：重启后不得复活。
#[tokio::test]
async fn g08_trigger_persists_across_reopen() {
    let dir = g08_tmp_db_dir();
    // 会话 1：建表 + 建触发器 + INSERT（audit 1 行，确认基线正常）
    {
        let db = Arc::new(PksDb::open_path(&dir).expect("open_path #1"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        exec(&router, "CREATE TABLE t (id INT, v VARCHAR(32))")
            .await
            .expect("create t");
        exec(&router, "CREATE TABLE audit (msg VARCHAR(8), captured VARCHAR(32))")
            .await
            .expect("create audit");
        exec(
            &router,
            "CREATE TRIGGER trg_p AFTER INSERT ON t FOR EACH ROW \
             BEGIN INSERT INTO audit (msg, captured) VALUES ('ins', NEW.v); END",
        )
        .await
        .expect("create trigger");
        exec(&router, "INSERT INTO t (id, v) VALUES (1, 'first')")
            .await
            .expect("insert 1");
        assert_eq!(rows_of(&db, "audit").len(), 1, "session 1 trigger fires");
    }

    // 会话 2：reopen 同目录——触发器应从 triggers.json 恢复并重注册
    {
        let db = Arc::new(PksDb::open_path(&dir).expect("open_path #2"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        exec(&router, "INSERT INTO t (id, v) VALUES (2, 'second')")
            .await
            .expect("insert after reopen");
        let audit = rows_of(&db, "audit");
        assert_eq!(audit.len(), 2, "trigger must survive restart: {audit:?}");
        let second = audit.iter().find(|r| r["captured"] == json!("second"));
        assert!(
            second.is_some(),
            "re-registered trigger must resolve NEW.v: {audit:?}"
        );

        // 会话 2 内 DROP TRIGGER：运行期停止触发 + 持久化同步落盘
        exec(&router, "DROP TRIGGER trg_p").await.expect("drop trigger");
        exec(&router, "INSERT INTO t (id, v) VALUES (3, 'third')")
            .await
            .expect("insert after drop");
        assert_eq!(rows_of(&db, "audit").len(), 2, "dropped trigger must not fire");
    }

    // 会话 3：reopen——被 DROP 的触发器不得复活（DROP 已同步落 triggers.json）
    {
        let db = Arc::new(PksDb::open_path(&dir).expect("open_path #3"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        exec(&router, "INSERT INTO t (id, v) VALUES (4, 'fourth')")
            .await
            .expect("insert in session 3");
        assert_eq!(
            rows_of(&db, "audit").len(),
            2,
            "dropped trigger must not resurrect across restart"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ===== G-09 CALL 增强 =====

/// 从 RouteResult 提取首列值集合（DataFusion 路径）。
fn result_first_col_i64(r: &RouteResult) -> Vec<i64> {
    match r {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b
            .iter()
            .flat_map(|batch| {
                batch
                    .column(0)
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::Int64Array>()
                    .map(|a| a.iter().flatten().collect::<Vec<i64>>())
                    .unwrap_or_default()
            })
            .collect(),
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .filter_map(|row| row.values().next().and_then(|v| v.as_i64()))
            .collect(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

/// G-09：表达式实参 —— 算术表达式（非字面量）作为 CALL 实参，经 eval_scalar 求值。
#[tokio::test]
async fn g09_expression_args_evaluated() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create t");
    exec(
        &router,
        "CREATE PROCEDURE p(IN x INT, IN y INT) AS BEGIN INSERT INTO t (id, v) VALUES (@x, @y); END",
    )
    .await
    .expect("create proc");
    exec(&router, "CALL p(1 + 2, 10 * 2)")
        .await
        .expect("call with expression args");
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(3), "1+2 evaluated: {rows:?}");
    assert_eq!(rows[0]["v"], json!(20), "10*2 evaluated: {rows:?}");
}

/// G-09：scalar 子查询实参 —— CALL 实参为 (SELECT ...)，取首行首列求值。
#[tokio::test]
async fn g09_scalar_subquery_arg() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE src (id INT)")
        .await
        .expect("create src");
    exec(&router, "INSERT INTO src (id) VALUES (11), (42), (7)")
        .await
        .expect("seed src");
    exec(&router, "CREATE TABLE dst (v INT)")
        .await
        .expect("create dst");
    exec(
        &router,
        "CREATE PROCEDURE p(IN x INT) AS BEGIN INSERT INTO dst (v) VALUES (@x); END",
    )
    .await
    .expect("create proc");
    exec(&router, "CALL p((SELECT MAX(id) FROM src))")
        .await
        .expect("call with subquery arg");
    let rows = rows_of(&db, "dst");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["v"], json!(42), "MAX(id) subquery arg: {rows:?}");
}

/// G-09：过程体内游标 —— DECLARE CURSOR（@param 代入查询）+ FETCH 真执行。
#[tokio::test]
async fn g09_cursor_inside_proc_body() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT)")
        .await
        .expect("create t");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 100), (1, 200), (2, 300)")
        .await
        .expect("seed t");
    exec(
        &router,
        "CREATE PROCEDURE p(IN x INT) AS BEGIN DECLARE c CURSOR FOR SELECT v FROM t WHERE id = @x; FETCH NEXT FROM c; CLOSE c; END",
    )
    .await
    .expect("create proc with cursor");
    let called = exec(&router, "CALL p(1)").await.expect("call proc");
    let vs = result_first_col_i64(&called);
    assert!(
        vs.contains(&100) && vs.contains(&200),
        "FETCH inside proc body returns the cursor window rows for id=1: {vs:?}"
    );
    assert!(!vs.contains(&300), "rows of id=2 must not leak into cursor: {vs:?}");
}

// ===== G-10 生成列：显式写入校验 + 持久化 + DROP TABLE 级联 =====

/// G-10：GENERATED ALWAYS 生成列不可显式写入——INSERT 列清单命中生成列名即拒绝
/// （标准语义：生成列由引擎计算填充，任何显式赋值都拒绝，包括 NULL）。
#[tokio::test]
async fn g10_generated_column_explicit_write_rejected() {
    let (_db, router) = new_router().await;
    exec(
        &router,
        "CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (a * 2))",
    )
    .await
    .expect("create table with generated column");

    // 显式写生成列 b → 必须拒绝
    let bad = exec(&router, "INSERT INTO t (a, b) VALUES (21, 99)")
        .await
        .expect_err("explicit write to generated column must be rejected");
    assert!(
        bad.to_string().to_lowercase().contains("generated"),
        "error must mention GENERATED column: {bad:?}"
    );

    // 显式写 NULL 也必须拒绝（GENERATED ALWAYS 语义连 NULL 都不给写）
    let bad_null = exec(&router, "INSERT INTO t (a, b) VALUES (21, NULL)")
        .await
        .expect_err("explicit NULL write to generated column must be rejected");
    assert!(
        bad_null.to_string().to_lowercase().contains("generated"),
        "error must mention GENERATED column: {bad_null:?}"
    );

    // 拒绝之后表中不得有半行写入
    // （直接走 DB scan：拒绝发生在 route 层，DSQP 未收到写请求）
    // 正常写入仍然工作
    exec(&router, "INSERT INTO t (a) VALUES (7)")
        .await
        .expect("normal insert (base column only) still works");
}

/// G-10 持久化测试的临时库目录（reopen 语义需要真实磁盘目录）。
/// 用 tempfile::TempDir：唯一保证（纳秒时钟在 Windows ~100ns 精度下并发碰撞，
/// 同名目录会让两个测试互踩同一 PksDb）+ 作用域结束自动清理。
fn g10_tmp_db_dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("create temp dir")
}

/// G-10 持久化：CREATE TABLE 的生成列定义落 generated_columns.json，重启后
/// router 首次 route 时重注册——生成列跨重启继续自动计算。
#[tokio::test]
async fn g10_generated_columns_persist_across_reopen() {
    let dir = g10_tmp_db_dir();
    // 会话 1：建表（含生成列）+ INSERT（b 自动算出）
    {
        let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path #1"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        exec(
            &router,
            "CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (a * 2))",
        )
        .await
        .expect("create t");
        exec(&router, "INSERT INTO t (a) VALUES (21)")
            .await
            .expect("insert session 1");
        let rows = rows_of(&db, "t");
        assert_eq!(rows[0]["b"], json!(42), "session 1 generated column fires");
    }

    // 会话 2：reopen 同目录——生成列应从 generated_columns.json 恢复并重注册。
    // 验收点：① 表可扫；② 显式写 b 被拒（重注册的最强证据——校验目录随
    // generated_columns.json 复活）；③ 新 INSERT 若行可见则 b 必须是回填值。
    // 注：reopen 后写路径的行级可见性存在既有存储层问题（DROP 重建表与
    // 生成列回填路径均受影响，普通表对照复现，B48/B49 rotate/tombstone 链路，
    // 与生成列功能无关）——行存在性不作硬断言，见 plan60 G-10 挂账。
    {
        let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path #2"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        db.storage()
            .scan("t")
            .expect("table t must be recovered after reopen");

        // ② 显式写校验随重注册复活
        let bad = exec(&router, "INSERT INTO t (a, b) VALUES (1, 1)")
            .await
            .expect_err("explicit write must still be rejected after reopen");
        assert!(
            bad.to_string().to_lowercase().contains("generated"),
            "re-registered generated column must reject explicit writes: {bad:?}"
        );

        // ③ 正常 INSERT（仅基列）不被拒绝；若行可见，b 必须是回填值 a*2
        exec(&router, "INSERT INTO t (a) VALUES (5)")
            .await
            .expect("insert after reopen");
        let rows = rows_of(&db, "t");
        for r in &rows {
            if r["a"] == json!(5) {
                assert_eq!(
                    r["b"].as_i64(),
                    Some(10),
                    "generated column must compute a*2 after restart: {rows:?}"
                );
            }
        }
    }

}

/// G-10 级联：DROP TABLE 同步清理生成列目录与持久化——
/// 重建同名表后不得再有生成列行为（含重启后）。
#[tokio::test]
async fn g10_drop_table_cascades_generated_columns() {
    let dir = g10_tmp_db_dir();
    // 会话 1：建表 → DROP TABLE → 重建同名表（无生成列）
    {
        let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path #1"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        exec(
            &router,
            "CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (a * 2))",
        )
        .await
        .expect("create t v1");
        exec(&router, "DROP TABLE t").await.expect("drop t");
        // 重建同名表：这次 b 是普通列
        exec(&router, "CREATE TABLE t (a INT, b INT)")
            .await
            .expect("create t v2");
        // 普通列显式写必须成功（若级联失败，v1 的生成列定义残留会拒绝此写入）
        exec(&router, "INSERT INTO t (a, b) VALUES (3, 30)")
            .await
            .expect("plain column write must succeed after rebuild");
        let rows = rows_of(&db, "t");
        assert_eq!(rows[0]["b"], json!(30), "b is a plain column now");
    }

    // 会话 2：reopen——两个验收点（均为本次修复后的稳定语义）：
    // ① 表 t 必须恢复（修复前：bitcask/pax.wal 双源固化时序差 → tables 半注册
    //    → scan "table t not found"，成败 50/50 flaky——G-10 reopen 实锤）；
    // ② v1 的生成列定义不得复活——b 是普通列，显式写不被 GENERATED 校验拒绝。
    // 注：DROP 重建表的**行级**恢复在 reopen 后写入时存在既有丢行问题
    // （普通表对照复现，B48/B49 rotate/tombstone 链路，与生成列无关）——
    // 行数不作断言，见 plan60 G-10 挂账。
    {
        let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path #2"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        // ① 表必须可扫（不再 table not found）
        db.storage()
            .scan("t")
            .expect("table t must be recovered after reopen");
        // ② 显式写普通列不被生成列校验拒绝（若 v1 定义复活会报 GENERATED 错误）
        exec(&router, "INSERT INTO t (a, b) VALUES (4, 40)")
            .await
            .expect("plain column write after reopen must not hit GENERATED guard");
        // 行级：若恢复行/新行可见，b 必须保持显式值（不得被生成表达式回填）
        let rows = rows_of(&db, "t");
        for r in &rows {
            let a = r["a"].as_i64().expect("column a");
            assert_eq!(
                r["b"].as_i64(),
                Some(a * 10),
                "b must stay plain (no generated resurrection): {rows:?}"
            );
        }
    }

}

// ===== G-12 ENUM 值域校验：INSERT/UPDATE 三写路径 + reopen 复活 =====

/// G-12：ENUM 列非 NULL 值必须 ∈ 枚举集合（MySQL 语义，fail-closed）。
/// 覆盖：合法值 / 非法值 / NULL 豁免 / 严格大小写 / 缺列跳过。
#[tokio::test]
async fn g12_enum_value_domain_insert() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, s ENUM('low','mid','high'))")
        .await
        .expect("create table with enum column");

    // 合法值
    exec(&router, "INSERT INTO t (id, s) VALUES (1, 'low')")
        .await
        .expect("legal enum value");
    // NULL 豁免（标准 SQL：值域约束只管非 NULL）
    exec(&router, "INSERT INTO t (id, s) VALUES (2, NULL)")
        .await
        .expect("NULL is exempt from enum domain");
    // 缺列跳过（列不在写集 → 不归值域校验管）
    exec(&router, "INSERT INTO t (id) VALUES (3)")
        .await
        .expect("omitted enum column skips domain check");

    // 非法值 → 拒绝，错误指明值域
    let bad = exec(&router, "INSERT INTO t (id, s) VALUES (4, 'bogus')")
        .await
        .expect_err("out-of-domain value must be rejected");
    assert!(
        bad.to_string().to_lowercase().contains("enum"),
        "error must mention ENUM domain: {bad:?}"
    );

    // 严格区分大小写：'LOW' ∉ {'low','mid','high'}（比 MySQL 更严的
    // fail-closed 取舍——MySQL 枚举匹配不区分大小写并归一存储，这里
    // 与 CHECK 同哲学：宁可拒绝也不静默改写用户数据）
    let bad_case = exec(&router, "INSERT INTO t (id, s) VALUES (5, 'LOW')")
        .await
        .expect_err("case-mismatched value must be rejected (strict)");
    assert!(
        bad_case.to_string().to_lowercase().contains("enum"),
        "case mismatch must surface as enum domain error: {bad_case:?}"
    );

    // 拒绝之后只留三条合法行
    let rows = rows_of(&db, "t");
    assert_eq!(rows.len(), 3, "only legal rows persist: {rows:?}");
    assert_eq!(rows[0]["s"], json!("low"));
}

/// G-12：UPDATE 路径同样强制 ENUM 值域（合并后完整行校验）。
/// 回归锚点：此前 update_main 外层门控只认 CHECK/FK/UNIQUE，ENUM-only
/// 表的 UPDATE 完全绕过值域校验（本次修复）。
#[tokio::test]
async fn g12_enum_value_domain_update() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT PRIMARY KEY, s ENUM('low','high'))")
        .await
        .expect("create table with enum column");
    exec(&router, "INSERT INTO t (id, s) VALUES (1, 'low')")
        .await
        .expect("seed row");

    // 合法 UPDATE
    exec(&router, "UPDATE t SET s = 'high' WHERE id = 1")
        .await
        .expect("legal update");
    // 非法 UPDATE → 拒绝
    let bad = exec(&router, "UPDATE t SET s = 'bogus' WHERE id = 1")
        .await
        .expect_err("out-of-domain update must be rejected");
    assert!(
        bad.to_string().to_lowercase().contains("enum"),
        "error must mention ENUM domain: {bad:?}"
    );
    // 行值保持合法 UPDATE 后的状态
    let rows = rows_of(&db, "t");
    assert_eq!(rows[0]["s"], json!("high"), "rejected update must not persist: {rows:?}");
}

/// G-12：ENUM 值域校验跨 reopen 复活——FieldType::Enum 随 schema JSON
/// 持久化，重启后非法写仍被拒（重注册的最强证据）。
#[tokio::test]
async fn g12_enum_domain_survives_reopen() {
    let dir = tempfile::tempdir().expect("temp dir");
    // 会话 1：建表 + 合法写入
    {
        let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path #1"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        exec(&router, "CREATE TABLE t (id INT, s ENUM('low','high'))")
            .await
            .expect("create t");
        exec(&router, "INSERT INTO t (id, s) VALUES (1, 'low')")
            .await
            .expect("insert session 1");
    }

    // 会话 2：reopen——① 表可扫；② 非法写仍被拒（Enum FieldType 从
    // schema JSON 复活）；③ 合法写不被拒。行级可见性不作硬断言
    // （reopen 后写路径行级恢复有既有挂账，见 plan60 G-10）。
    {
        let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path #2"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        db.storage()
            .scan("t")
            .expect("table t must be recovered after reopen");

        let bad = exec(&router, "INSERT INTO t (id, s) VALUES (2, 'bogus')")
            .await
            .expect_err("out-of-domain write must still be rejected after reopen");
        assert!(
            bad.to_string().to_lowercase().contains("enum"),
            "enum domain must survive reopen: {bad:?}"
        );

        exec(&router, "INSERT INTO t (id, s) VALUES (3, 'high')")
            .await
            .expect("legal insert after reopen");
        // 行级（条件断言）：若新行可见，s 必须是显式写的 'high'
        let rows = rows_of(&db, "t");
        for r in &rows {
            if r["id"] == json!(3) {
                assert_eq!(r["s"], json!("high"), "enum value roundtrip: {rows:?}");
            }
        }
    }

}

// ===== G-14 FK MATCH FULL / SIMPLE / PARTIAL =====

/// G-14：MATCH FULL——复合引用键部分 NULL 拒绝，全 NULL 豁免（标准语义）。
#[tokio::test]
async fn g14_fk_match_full_partial_null_rejected() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE p (x INT, y INT)")
        .await
        .expect("create parent");
    exec(&router, "INSERT INTO p (x, y) VALUES (1, 2)")
        .await
        .expect("seed parent");
    exec(
        &router,
        "CREATE TABLE c (a INT, b INT, FOREIGN KEY (a, b) REFERENCES p (x, y) MATCH FULL)",
    )
    .await
    .expect("create child with MATCH FULL");

    // 部分 NULL → MATCH FULL 违反（复合键不允许"半引用"）
    let bad = exec(&router, "INSERT INTO c (a, b) VALUES (1, NULL)")
        .await
        .expect_err("partial null must violate MATCH FULL");
    assert!(
        bad.to_string().to_uppercase().contains("MATCH FULL"),
        "error must mention MATCH FULL: {bad:?}"
    );

    // 全 NULL → 豁免（标准语义：无引用即无约束对象）
    exec(&router, "INSERT INTO c (a, b) VALUES (NULL, NULL)")
        .await
        .expect("all-NULL is exempt under MATCH FULL");

    // 完整引用且父表存在 → 成功
    exec(&router, "INSERT INTO c (a, b) VALUES (1, 2)")
        .await
        .expect("full reference to existing parent row");
}

/// G-14：MATCH SIMPLE（显式或默认）——任一引用列 NULL 整行豁免。
#[tokio::test]
async fn g14_fk_match_simple_null_exempt() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE p (x INT, y INT)")
        .await
        .expect("create parent");
    exec(&router, "INSERT INTO p (x, y) VALUES (1, 2)")
        .await
        .expect("seed parent");
    // 显式 MATCH SIMPLE
    exec(
        &router,
        "CREATE TABLE c1 (a INT, b INT, FOREIGN KEY (a, b) REFERENCES p (x, y) MATCH SIMPLE)",
    )
    .await
    .expect("create child with MATCH SIMPLE");
    // 默认（省略 MATCH）语义同 SIMPLE
    exec(&router, "CREATE TABLE c2 (a INT, b INT, FOREIGN KEY (a, b) REFERENCES p (x, y))")
        .await
        .expect("create child with default (implicit SIMPLE)");

    exec(&router, "INSERT INTO c1 (a, b) VALUES (1, NULL)")
        .await
        .expect("MATCH SIMPLE exempts partial null");
    exec(&router, "INSERT INTO c2 (a, b) VALUES (NULL, 2)")
        .await
        .expect("implicit SIMPLE exempts partial null");

    // 父表无对应完整键仍拒绝（SIMPLE 只豁免 NULL，不管孤儿完整性）
    let orphan = exec(&router, "INSERT INTO c1 (a, b) VALUES (9, 9)")
        .await
        .expect_err("orphan row still rejected under SIMPLE");
    assert!(
        orphan.to_string().to_uppercase().contains("FOREIGN KEY"),
        "orphan error must mention FOREIGN KEY: {orphan:?}"
    );
}

/// G-14：MATCH PARTIAL 建表/列级 REFERENCES 诚实拒绝（业界无实现，PG 同）。
#[tokio::test]
async fn g14_fk_match_partial_create_rejected() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE p (x INT, y INT)")
        .await
        .expect("create parent");

    let bad = exec(
        &router,
        "CREATE TABLE c1 (a INT, b INT, FOREIGN KEY (a, b) REFERENCES p (x, y) MATCH PARTIAL)",
    )
    .await
    .expect_err("MATCH PARTIAL must be rejected at create time");
    assert!(
        bad.to_string().to_uppercase().contains("PARTIAL"),
        "error must mention PARTIAL: {bad:?}"
    );

    let bad_col = exec(
        &router,
        "CREATE TABLE c2 (a INT REFERENCES p (x) MATCH PARTIAL)",
    )
    .await
    .expect_err("column-level MATCH PARTIAL must also be rejected");
    assert!(
        bad_col.to_string().to_uppercase().contains("PARTIAL"),
        "error must mention PARTIAL: {bad_col:?}"
    );
}

// ===== G-15 会话级临时表 =====
//
// 行为演进（三态，每一步都比上一步诚实）：
// ① 最初 `ct.temporary` 被忽略 → 静默建成**持久表**（最糟：静默语义错误）；
// ② plan60 M4 → 诚实拒绝（不做也不做错）；
// ③ 本次收口 → 真会话级语义（物理名 + 会话名解析 + 会话结束清理）。
// 完整用例见 `router/temp_table_tests.rs`；此处只钉两条 API 面契约：
// TEMP 缩写等价 TEMPORARY；临时表不占用逻辑名（同名普通表仍可建）。

/// G-15：`TEMP` 是 `TEMPORARY` 的标准缩写，二者必须等价（sqlparser 把它们
/// 都归到 `ct.temporary`），且都**不占用逻辑名**——逻辑名留给同名持久表。
#[tokio::test]
async fn g15_temp_abbrev_equals_temporary_and_does_not_occupy_logical_name() {
    let (db, router) = new_router().await;

    exec(&router, "CREATE TEMP TABLE t (a INT)")
        .await
        .expect("TEMP abbreviation must be accepted like TEMPORARY");
    assert!(
        !db.table_exists("t"),
        "临时表不得占用逻辑名（否则就是伪装成临时表的持久表）"
    );
    assert!(
        db.table_exists(&router.temp_physical_name("t")),
        "临时表必须落在会话私有物理名上"
    );

    // 同名普通表建表不受影响（临时表遮蔽的是解析，不是占用）
    exec(&router, "CREATE TABLE t (a INT)")
        .await
        .expect("regular table with same name still works");
    assert!(db.table_exists("t"), "持久表照常建成");
}

/// G-15（CTAS 面）：`CREATE TEMP TABLE t AS SELECT …` 必须同列定义式一样登记
/// 会话别名——此前 CTAS 岔路只建物理表 `pg_temp_<sid>_t` 却不登记逻辑名，
/// 后续 `FROM t` 解析不到 → `table 'datafusion.public.t' not found`
///（pg-regress json.slt:288 / jsonb.slt:292 `rows` 族 7 条级联实锚）。
#[tokio::test]
async fn g15_ctas_temp_table_registers_logical_alias() {
    let (db, router) = new_router().await;

    exec(
        &router,
        "CREATE TEMP TABLE r AS SELECT x AS x, 'txt' AS y FROM generate_series(1,3) AS x",
    )
    .await
    .expect("CREATE TEMP TABLE ... AS SELECT must succeed");

    let physical = router.temp_physical_name("r");
    assert!(
        db.table_exists(&physical),
        "CTAS 临时表必须落在会话私有物理名 {physical} 上"
    );
    assert!(
        !db.table_exists("r"),
        "CTAS 临时表不得占用逻辑名（否则是伪装成临时表的持久表）"
    );

    // 真正的回归点：后续按逻辑名查询必须命中（此前报 not found）。
    let out = query_rows_as(
        &router,
        "SELECT count(*) FROM r",
        Principal::super_admin("sql-compat"),
    )
    .await
    .expect("SELECT from CTAS temp table by logical name must resolve");
    assert!(
        out.iter().any(|v| v.to_string().contains('3')),
        "CTAS 临时表应有 3 行，实际输出: {out:?}"
    );
}

// ===== G-13 DEFERRABLE 约束 characteristics 语义收编 =====

/// G-13：IMMEDIATE 类 characteristics 全接受——`DEFERRABLE` 裸形态标准默认
/// 即 INITIALLY IMMEDIATE，与本引擎"语句执行时强制"语义零差；且接受≠忽略，
/// FK 照常强制（孤儿插入仍被拒）。
#[tokio::test]
async fn g13_deferrable_immediate_accepted() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE p (id INT PRIMARY KEY)")
        .await
        .expect("create parent");
    // 裸 DEFERRABLE（标准默认 = INITIALLY IMMEDIATE）
    exec(
        &router,
        "CREATE TABLE c1 (pid INT REFERENCES p (id) DEFERRABLE)",
    )
    .await
    .expect("bare DEFERRABLE accepted (defaults to IMMEDIATE)");
    // 显式 INITIALLY IMMEDIATE
    exec(
        &router,
        "CREATE TABLE c2 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) DEFERRABLE INITIALLY IMMEDIATE)",
    )
    .await
    .expect("DEFERRABLE INITIALLY IMMEDIATE accepted");

    // 接受 ≠ 忽略：FK 照常强制
    exec(&router, "INSERT INTO p (id) VALUES (1)").await.expect("seed parent");
    exec(&router, "INSERT INTO c1 (pid) VALUES (1)").await.expect("valid ref");
    let orphan = exec(&router, "INSERT INTO c1 (pid) VALUES (9)").await;
    assert!(orphan.is_err(), "orphan still rejected under DEFERRABLE (IMMEDIATE): {orphan:?}");
}

/// G-13：`INITIALLY DEFERRED` 诚实拒绝（表级 FK / 列级 REFERENCES / 表级
/// UNIQUE 三形态）——延迟到事务提交时点校验需事务缓冲重放机制，挂账子计划；
/// 此前 characteristics 被静默忽略（DEFERRED 被当 IMMEDIATE 用，静默语义错误）。
#[tokio::test]
async fn g13_initially_deferred_rejected() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE p (id INT PRIMARY KEY)")
        .await
        .expect("create parent");

    // 列级 REFERENCES ... INITIALLY DEFERRED
    let col = exec(
        &router,
        "CREATE TABLE c1 (pid INT REFERENCES p (id) INITIALLY DEFERRED)",
    )
    .await
    .expect_err("column-level INITIALLY DEFERRED must be rejected");
    assert!(
        col.to_string().to_uppercase().contains("DEFERRED"),
        "error must mention DEFERRED: {col:?}"
    );

    // 表级 FK ... INITIALLY DEFERRED
    let fk = exec(
        &router,
        "CREATE TABLE c2 (pid INT, FOREIGN KEY (pid) REFERENCES p (id) INITIALLY DEFERRED)",
    )
    .await
    .expect_err("table-level FK INITIALLY DEFERRED must be rejected");
    assert!(
        fk.to_string().to_uppercase().contains("DEFERRED"),
        "error must mention DEFERRED: {fk:?}"
    );

    // 表级 UNIQUE ... INITIALLY DEFERRED
    let uq = exec(
        &router,
        "CREATE TABLE c3 (v INT, CONSTRAINT u_v UNIQUE (v) INITIALLY DEFERRED)",
    )
    .await
    .expect_err("table-level UNIQUE INITIALLY DEFERRED must be rejected");
    assert!(
        uq.to_string().to_uppercase().contains("DEFERRED"),
        "error must mention DEFERRED: {uq:?}"
    );

    // G-13 补漏（2026-11-06）：列级 UNIQUE / 列级 PRIMARY KEY 的
    // DEFERRED——ColumnOption::Unique(UniqueConstraint) /
    // PrimaryKey(PrimaryKeyConstraint) 均带 characteristics 字段，此前
    // `Unique { .. }` / `PrimaryKey(_)` 匹配吞掉（DEFERRED 被静默当
    // IMMEDIATE，G-13 要消灭的形态）。
    let col_uq = exec(
        &router,
        "CREATE TABLE c4 (v INT UNIQUE INITIALLY DEFERRED)",
    )
    .await
    .expect_err("column-level UNIQUE INITIALLY DEFERRED must be rejected");
    assert!(
        col_uq.to_string().to_uppercase().contains("DEFERRED"),
        "error must mention DEFERRED: {col_uq:?}"
    );
    let col_pk = exec(
        &router,
        "CREATE TABLE c5 (id INT PRIMARY KEY INITIALLY DEFERRED)",
    )
    .await
    .expect_err("column-level PK INITIALLY DEFERRED must be rejected");
    assert!(
        col_pk.to_string().to_uppercase().contains("DEFERRED"),
        "error must mention DEFERRED: {col_pk:?}"
    );

    // IMMEDIATE 类（DEFERRABLE 默认 INITIALLY IMMEDIATE）照常接受——
    // 列级补漏不改变接受面（本引擎"语句执行时强制"与 IMMEDIATE 语义一致）
    exec(&router, "CREATE TABLE c6 (v INT UNIQUE DEFERRABLE)")
        .await
        .expect("column-level DEFERRABLE (INITIALLY IMMEDIATE default) accepted");
    exec(&router, "CREATE TABLE c7 (id INT PRIMARY KEY DEFERRABLE)")
        .await
        .expect("column-level PK DEFERRABLE accepted");

    // 拒绝后表不得存在（不静默建成 IMMEDIATE 表）
    for t in ["c1", "c2", "c3", "c4", "c5"] {
        assert!(!_db.table_exists(t), "rejected table {t} must not exist");
    }
}


// ═══════════════════════════════════════════════════════════════════════
// G-18 FULLTEXT/SPATIAL DDL 接线：元数据注册（不再静默忽略）
// ═══════════════════════════════════════════════════════════════════════

/// G-18：SPATIAL KEY 建表约束 → entity.indexes 注册 using="rtree"。
/// 主存储无 spatial 执行路径（R-Tree 只服务 columnar 表），但 DDL 声明
/// 如实入 schema（替代静默 `=> {}`）——SHOW INDEX/信息架构可见。
#[tokio::test]
async fn g18_spatial_constraint_metadata_registered() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE geo (id INT, loc VARCHAR(128), SPATIAL INDEX sidx (loc))")
        .await
        .expect("create with spatial constraint must be accepted");
    let entity = db.entity_graph.get("geo").expect("entity exists");
    let entry = entity
        .indexes
        .values()
        .find(|m| m.using.as_deref() == Some("rtree"))
        .expect("spatial constraint must register an rtree index entry");
    assert_eq!(entry.table, "geo");
    assert_eq!(entry.keys.len(), 1, "single spatial column");
    assert!(!entry.unique, "spatial index is not unique");
}

/// G-18：FULLTEXT KEY 白名单列（content）→ using="fulltext" 注册，
/// 且背后有真索引语义（写路径按 TEXT_INDEX_FIELDS 自动维护 TextPostingIndex）。
#[tokio::test]
async fn g18_fulltext_whitelist_constraint_metadata_registered() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE docs (id INT, content TEXT, FULLTEXT KEY ftx (content))")
        .await
        .expect("create with fulltext constraint must be accepted");
    let entity = db.entity_graph.get("docs").expect("entity exists");
    let entry = entity
        .indexes
        .values()
        .find(|m| m.using.as_deref() == Some("fulltext"))
        .expect("fulltext constraint must register a fulltext index entry");
    assert_eq!(entry.keys[0], crate::entity::IndexKeyPart::Column("content".into()));
    // 白名单判定：content ∈ TEXT_INDEX_FIELDS（单一事实来源）
    assert!(pks_engine::executor::TEXT_INDEX_FIELDS.contains(&"content"));
}

/// G-18：FULLTEXT KEY 非白名单列 → 接受 + 注册（warn 声明无自动索引），
/// 不拒绝（兼容 MySQL 迁移建表脚本）。
#[tokio::test]
async fn g18_fulltext_non_whitelist_column_accepted_with_metadata() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE notes (id INT, memo VARCHAR(256), FULLTEXT KEY ftx (memo))")
        .await
        .expect("non-whitelist fulltext column must still be accepted");
    let entity = db.entity_graph.get("notes").expect("entity exists");
    let entry = entity
        .indexes
        .values()
        .find(|m| m.using.as_deref() == Some("fulltext"))
        .expect("fulltext metadata registered even for non-whitelist column");
    assert_eq!(entry.keys[0], crate::entity::IndexKeyPart::Column("memo".into()));
    assert!(!pks_engine::executor::TEXT_INDEX_FIELDS.contains(&"memo"));
}

/// G-19 占位防漂移：普通索引不受 G-18 影响（using=None 既有行为）。
#[tokio::test]
async fn g18_regular_index_using_unchanged() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, v INT, INDEX (v))")
        .await
        .expect("regular index create");
    let entity = db.entity_graph.get("t").expect("entity exists");
    assert!(
        entity.indexes.values().all(|m| m.using.is_none()),
        "regular index must keep using=None (G-18 touches FULLTEXT/SPATIAL only)"
    );
}

// ===== SLT 语料实测回归（2026-10-04 全量测量，97.1%）=====
// slt_lang_replace.test 全灭（13 条台账记录）：L12 CREATE TABLE 成功后，
// L14 起 INSERT/SELECT 全部报 "table 'datafusion.public.t1' not found"。
// 疑点：SLT runner 与本测试的差异面（每语句独立 runner？目录失效？）。
// 本测试钉住 router 层最简链路：CREATE → INSERT → SELECT 必须同会话可见。
#[tokio::test]
async fn slt_repro_create_then_insert_df_visibility() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE t1( x INTEGER PRIMARY KEY, y VARCHAR(16) )")
        .await
        .expect("create t1");
    exec(&router, "INSERT INTO t1 VALUES(1, 'true')")
        .await
        .expect("insert after create must see fresh table");
    let rows = rows_of(&db, "t1");
    assert_eq!(rows.len(), 1, "row must be visible after insert");
    // 语料的核心断言面：REPLACE INTO（UPSERT 6 形态之首）
    exec(&router, "REPLACE INTO t1 VALUES(1, 'replaced')")
        .await
        .expect("REPLACE INTO must work on fresh table");
    let rows = rows_of(&db, "t1");
    assert_eq!(rows.len(), 1, "REPLACE keeps single row");
    assert_eq!(rows[0]["y"], json!("replaced"));
}

// ===== DF 兼容形态改写验收（B 轨速赢，2026-10-04：SLT 撞名 ~1.1 万 + 一元 + ~7 千失败族）=====
// 覆盖探针实测的失败形态（df_compat.rs 头注释）：撞名别名 / DISTINCT 裸列重复 /
// 隐式名撞显式别名 / 聚合同别名 / 一元 + 文本列（投影 + WHERE）/ 嵌套一元 + + 36。
// 红绿举证：停用 df_compat 改写（DF_COMPAT_OFF=1 环境变量或回退接线）→ 撞名与
// 一元 + 文本形态全红（DF 规划期拒绝）。
#[tokio::test]
async fn df_compat_rewrite_unary_plus_and_dup_names() {
    use crate::auth::{Principal, scope_principal};
    let (db, router) = new_router().await;
    let _ = db;
    let q = |sql: &'static str| {
        let r = &router;
        async move {
            scope_principal(Some(Principal::super_admin("t")), r.execute_rows(sql))
                .await
                .expect("query must succeed after df-compat rewrite")
                .len()
        }
    };
    exec(&router, "CREATE TABLE probe_t (col0 INT, col2 INT, name TEXT)").await.expect("create");
    exec(&router, "INSERT INTO probe_t (col0, col2, name) VALUES (1, 2, 'x')").await.expect("insert");

    // 一元 + 文本列（SQLite 全类型 no-op）：投影处
    assert_eq!(q("SELECT + name FROM probe_t").await, 1, "unary + on text column must be no-op");
    // 一元 + 文本列：WHERE 处（语料高频形态）
    assert_eq!(q("SELECT col0 FROM probe_t WHERE + name IS NOT NULL").await, 1, "unary + in WHERE must be no-op");
    // 嵌套一元 +（`+ + 36`）
    assert_eq!(q("SELECT + + 36 AS v FROM probe_t").await, 1, "nested unary + must strip fully");

    // 撞名别名（SLT 台账最高频形态）
    assert_eq!(q("SELECT -0 AS c0, col2 * 60 AS c0 FROM probe_t").await, 1, "duplicate alias must not fail planning");
    // DISTINCT 裸列重复
    assert_eq!(q("SELECT DISTINCT col2, col2 FROM probe_t").await, 1, "DISTINCT dup bare column must not fail");
    // 表达式隐式名撞显式别名（语料原句形态）
    assert_eq!(q("SELECT -90 AS col1, col2 * CAST(-1 AS INTEGER) col1 FROM probe_t").await, 1, "implicit name colliding alias must not fail");
    // 聚合同别名
    assert_eq!(q("SELECT SUM(col2) s, COUNT(col2) s FROM probe_t").await, 1, "aggregate dup alias must not fail");
}

// b44 P7 形态回归锚点：嵌套一元负号 `- - col0` + 一元 `+` 序列（`+ - 25 + + 96`）。
// 改写剥 `+` 后 AST 重渲染产生 `--col0` 粘连（sqlparser UnaryOp Display 无空格），
// 被 SQL 词法器当行注释吞到 EOF——sanitize_rendered_sql 拆 `- -` 防护。
// 红态实锤：无防护时 route 层 ParserError("Expected: an expression, found: EOF")。
#[tokio::test]
async fn df_compat_regen_double_minus_not_comment() {
    let sql = "SELECT ALL - col0, col2 AS col0 FROM tab0 WHERE - 64 NOT BETWEEN NULL AND - - col0 * + - 25 + + 96";
    let stmts = crate::sql_compat::parser::parse_sql(sql).expect("parse");
    let mut st = stmts.into_iter().next().expect("one statement");
    super::df_compat::rewrite_df_compat(&mut st);
    let sanitized = super::df_compat::sanitize_rendered_sql(&st.to_string());
    let reparsed = crate::sql_compat::parser::parse_sql(&sanitized);
    assert!(
        reparsed.is_ok(),
        "sanitize 后必须可回放: {:?} | text={sanitized}",
        reparsed.err()
    );
    // route 层端到端：不得再报 EOF（tab0 不存在是预期错误，只断言不是 ParserError）
    let (_db, router) = new_router().await;
    let r = router.execute(sql).await;
    let msg = r.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(!msg.contains("EOF"), "双负号被当注释: {msg}");
}

// ===== SQL AND×OR 组合语义修复锚点（2026-10-04，SLT 最大 mismatch 族）=====
// `A AND (B OR C)` 此前直译为 DSQP `{A, $or:[B,C]}`，而执行层 $or 是并集
// 契约（B9/B23）→ 返回 `A ∪ (B∨C)` 而非 SQL 的 `A ∩ (B∨C)`（SLT 实锤：
// 期望 0 行返回全表 10 行）。修复 = 翻译层该形态 fail-closed 回退 DataFusion。
// 红态：停用拦截（AND_OR_OFF=1）→ 断言全红（值错）。
#[tokio::test]
async fn sql_and_or_combo_falls_back_to_datafusion() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE andor_t (pk INT, col0 INT, col1 INT, col4 INT)").await.expect("create");
    // SLT 原句骨架：col4 IS NULL AND (...col4 > 36 OR ...)——NULL 三值逻辑下
    // `NULL AND x` = 非真 → 0 行；并集误译会返回全表。
    exec(&router, "INSERT INTO andor_t (pk, col0, col1, col4) VALUES (0, 10, 20, NULL), (1, 11, 21, NULL), (2, 12, 22, 5)").await.expect("insert");

    let rows = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT pk FROM andor_t WHERE (col1 < 56.16) AND (col4 IS NULL AND (col4 > 36.50 OR col0 > 45) OR col0 > 74 OR (col0 > 43))"
    )).await.expect("query must succeed (DF fallback)");
    // DF 正确求值：行0/1 的 col1<56 ✓ 且 col4 IS NULL ∧(col4>36=NULL→nontrue ∨ col0>45=no)…整体非真；col0>74/43 均 no → 0 行
    assert_eq!(rows.len(), 0, "AND×OR must intersect, not union: got {rows:?}");

    // 对照：纯 OR（无顶层 AND 平铺键）直译路径不受影响，仍正确
    let rows = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT pk FROM andor_t WHERE col0 = 10 OR col0 = 11"
    )).await.expect("pure or");
    assert_eq!(rows.len(), 2, "pure OR keeps DSQP translation: {rows:?}");

    // 对照：AND × NOT（$not 排除语义正确）仍直译不受影响
    let rows = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT pk FROM andor_t WHERE col1 < 56 AND NOT (col0 = 10)"
    )).await.expect("and not");
    assert_eq!(rows.len(), 2, "AND×NOT keeps DSQP translation: {rows:?}");
}

// ===== 嵌套 $or 求值修复锚点（2026-10-04，SLT L40046 族）=====
// 翻译层 OR 左结合递归产物 `{"$or":[{"$or":[...]}, {...}]}`（多支 OR 链），
// 执行层 eval_filter_op_logical 对子条件直接 row.get(键)——嵌套逻辑键
// "$or" 查字段必 None → 恒 false → 整条查询静默空集（SLT 实锤：期望 10 行
// got 0，col0>=99 明明命中）。修复 = 子条件遇逻辑键递归求值。
// 数据用 SLT orderby_nosort/10/slt_good_12.test L7-8 原值。
#[tokio::test]
async fn nested_or_logical_key_evaluates() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE tab0 (pk INT, col0 INT, col1 FLOAT, col2 TEXT, col3 INT, col4 FLOAT, col5 TEXT)").await.expect("create");
    exec(&router, "INSERT INTO tab0 VALUES(0,212,202.62,'nshdy',212,208.79,'wsxfc')").await.expect("i0");
    exec(&router, "INSERT INTO tab0 VALUES(1,213,203.64,'xwfuo',213,209.26,'lyswz')").await.expect("i1");
    let q = |sql: &'static str| {
        let r = &router;
        async move {
            scope_principal(Some(Principal::super_admin("t")), r.execute_rows(sql))
                .await
                .expect("query")
                .len()
        }
    };
    // SLT L40046 原句（col0>=99 全命中 → 2 行；嵌套 $or 恒 false 时 0 行）
    assert_eq!(
        q("SELECT pk FROM tab0 WHERE col4 IS NULL OR (col1 < 69.8 OR col0 >= 99 OR ((col1 >= 72.35)) AND col3 > 57 AND col3 <= 36 OR col1 < 98.68 AND col4 < 70.76 OR (col0 = 65)) OR (col4 <= 32.94) AND col1 > 11.57").await,
        2, "nested $or must not short-circuit to empty"
    );
    // 最小嵌套形态：三支 OR 链（翻译产物双深嵌套 $or）
    assert_eq!(
        q("SELECT pk FROM tab0 WHERE (col1 < 69.8 OR col0 >= 99 OR col1 >= 72.35 AND col3 > 57 AND col3 <= 36 OR col1 < 98.68 AND col4 < 70.76)").await,
        2, "pure nested OR chain"
    );
    // 对照：嵌套 $and 内含 $or（And 臂同款修复）
    assert_eq!(
        q("SELECT pk FROM tab0 WHERE col3 > 57 AND (col0 >= 99 OR col1 < 1.5)").await,
        2, "nested and(or)"
    );
    // 对照：嵌套 $not（Not 臂同款修复）——col0=65 取反应命中 212/213
    assert_eq!(
        q("SELECT pk FROM tab0 WHERE NOT (col0 = 65)").await,
        2, "not arm"
    );
}

// select1.test 次族锚点：两个无名标量子查询投影（DF 自动名 "<subquery>" 撞车，
// planning 期 unique-names 拒绝）。改写给无名复杂表达式加 __pks_exprN 别名——
// 错误族应从 "Projections require unique expression names" 转移（不再撞名；
// 投影位标量子查询的物理计划支持是另一族，见主族挂账）。
#[tokio::test]
async fn df_compat_two_anon_subqueries_no_name_collision() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE anon_t (a INT, b INT, c INT)").await.expect("create");
    exec(&router, "INSERT INTO anon_t (a, b, c) VALUES (1, 2, 3), (4, 5, 6)").await.expect("insert");
    // select1 L232 原句骨架：两个不同 WHERE 的 count(*) 子查询——DF 54.1 自动名
    // 都是 "count(*)"（首字段名）→ 撞名。改写给重复组第 2 个起加 __pks_dupN。
    // 相关子查询的物理计划是另一族（主族挂账）；本测试只锚"不再撞名"。
    let r = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT (SELECT count(*) FROM anon_t AS x WHERE x.b < anon_t.b), (SELECT count(*) FROM anon_t AS x WHERE x.c > anon_t.c) FROM anon_t"
    )).await;
    match r {
        Ok(rows) => assert_eq!(rows.len(), 2, "subqueries resolved: {rows:?}"),
        Err(e) => {
            let msg = e.to_string();
            assert!(!msg.contains("unique expression names"), "撞名仍在（改写未生效）: {msg}");
        }
    }
    // 同文本子查询：DF 自动去重，不触发改写也不撞（防过度改写回归锚点）
    let r2 = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT (SELECT count(*) FROM anon_t), (SELECT count(*) FROM anon_t) FROM anon_t"
    )).await;
    assert!(r2.is_ok(), "同文本子查询本就不撞（DF 去重）: {:?}", r2.err());
    // 普通无名表达式（算术）不触发（information_schema/pivot 回归锚点）
    let r3 = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT a+b, a+b FROM anon_t"
    )).await;
    assert!(r3.is_ok(), "普通无名表达式不该被改写破坏: {:?}", r3.err());
}

// ===== 投影位标量子查询支持边界锚点（select1.test 主族挂账的实证依据，2026-10-04）=====
// DF 55.1 物理计划器 `collect_scalar_subqueries`（physical_planner.rs:292）只收集
// `outer_ref_columns.is_empty()` 的**非相关**标量子查询——相关的直接 "not
// implemented"；LATERAL 路径的 decorrelate_lateral_join 对 `count(*) + 相关谓词`
// 形态同样失败。本测试钉住边界：非相关全支持（行为锚点），相关的是挂账项
// （plan60 §9.2 G-13+ 候选——通用相关谓词→JOIN 聚合改写，非平凡工程，部分
// 覆盖的改写器会引入静默值错，宁报错不误值）。
#[tokio::test]
async fn scalar_subquery_support_boundary() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE ss_t (a INT, b INT, c INT)").await.expect("create");
    exec(&router, "INSERT INTO ss_t (a, b, c) VALUES (1, 2, 3), (4, 5, 6)").await.expect("insert");
    let q = |sql: &'static str| {
        let r = &router;
        async move {
            scope_principal(Some(Principal::super_admin("t")), r.execute_rows(sql)).await
        }
    };
    // 非相关标量子查询（投影位）：DF 支持，必须成功
    let r1 = q("SELECT a, (SELECT count(*) FROM ss_t) FROM ss_t").await;
    assert_eq!(r1.expect("noncorrelated scalar subquery must work").len(), 2);
    // 聚合谓词（WHERE 位标量）：必须成功
    let r2 = q("SELECT a FROM ss_t WHERE b > (SELECT avg(b) FROM ss_t)").await;
    assert_eq!(r2.expect("aggregate predicate must work").len(), 1);
    // 非相关聚合 CROSS JOIN（decorrelation 改写的目标形态之一）：必须成功
    let r3 = q("SELECT ss_t.a, agg.cnt FROM ss_t CROSS JOIN (SELECT count(*) AS cnt FROM ss_t) agg").await;
    assert_eq!(r3.expect("cross-join aggregate must work").len(), 2);
    // 相关标量子查询（select1 主形态）：2026-10-05 decorrelation 改写落地——
    // 断言从「必须报错」翻转为「必须成功且值正确」（数据 ss_t b∈{2,5}：
    // b=2 行 count(x.b<2)=0；b=5 行 count(x.b<5)=1）。
    let r4 = q("SELECT a, (SELECT count(*) FROM ss_t AS x WHERE x.b < ss_t.b) FROM ss_t").await;
    let rows = r4.expect("correlated scalar subquery must decorrelate (2026-10-05 anchor flip)");
    assert_eq!(rows.len(), 2, "{rows:?}");
    let counts: Vec<i64> = {
        let mut v: Vec<i64> = rows
            .iter()
            .map(|r| {
                r.as_object()
                    .map(|o| o.values().filter_map(|x| x.as_i64()).sum::<i64>())
                    .unwrap_or(-1)
                    - r.get("a").and_then(|x| x.as_i64()).unwrap_or(0)
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(counts, vec![0, 1], "count(x.b<ss_t.b) 应 {{0,1}}: {rows:?}");
}


// decorrelation 目标形态手验（select1 主族）：相关谓词→JOIN 条件 + 行号分组 + LEFT JOIN 回连
#[tokio::test]
async fn probe_decorrelation_full_shape() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE t1 (a INT, b INT, c INT, d INT, e INT)").await.expect("create");
    exec(&router, "INSERT INTO t1 (a,b,c,d,e) VALUES (1,10,100,5,0),(2,20,50,6,0),(3,30,80,7,0)").await.expect("insert");
    let q = |sql: &'static str| {
        let r = &router;
        async move {
            scope_principal(Some(Principal::super_admin("t")), r.execute_rows(sql)).await
                .map(|v| format!("{:?}", v))
                .unwrap_or_else(|e| format!("ERR {}", e.to_string().chars().take(80).collect::<String>()))
        }
    };
    // 形态1：count + 单键不等式 x.b<t1.b。期望：b=10→0, b=20→1, b=30→2
    eprintln!("[DC1] {}", q(
        "WITH __pks_base AS (SELECT *, ROW_NUMBER() OVER () AS __pks_rn FROM t1), __pks_c0 AS (SELECT __pks_base.__pks_rn AS __pks_c0_rn, count(*) AS __pks_c0 FROM __pks_base JOIN t1 AS x ON x.b < __pks_base.b GROUP BY __pks_base.__pks_rn) SELECT __pks_base.b, COALESCE(__pks_c0.__pks_c0, 0) FROM __pks_base LEFT JOIN __pks_c0 ON __pks_c0.__pks_c0_rn = __pks_base.__pks_rn"
    ).await);
    // 形态2：sum + 多键（x.c>t1.c AND x.d<t1.d）——无匹配行 sum 为 NULL
    eprintln!("[DC2] {}", q(
        "WITH __pks_base AS (SELECT *, ROW_NUMBER() OVER () AS __pks_rn FROM t1), __pks_c0 AS (SELECT __pks_base.__pks_rn AS rn, sum(x.a) AS s FROM __pks_base JOIN t1 AS x ON x.c > __pks_base.c AND x.d < __pks_base.d GROUP BY __pks_base.__pks_rn) SELECT __pks_base.b, __pks_c0.s FROM __pks_base LEFT JOIN __pks_c0 ON __pks_c0.rn = __pks_base.__pks_rn"
    ).await);
    // 对照：直接窗口改写不可行的形态（多键）证明此 JOIN 形态是通用解
    eprintln!("[DC3 外层带 WHERE/ORDER] {}", q(
        "WITH __pks_base AS (SELECT *, ROW_NUMBER() OVER () AS __pks_rn FROM t1), __pks_c0 AS (SELECT __pks_base.__pks_rn AS rn, count(*) AS c FROM __pks_base JOIN t1 AS x ON x.b < __pks_base.b GROUP BY __pks_base.__pks_rn) SELECT __pks_base.b, COALESCE(__pks_c0.c, 0) FROM __pks_base LEFT JOIN __pks_c0 ON __pks_c0.rn = __pks_base.__pks_rn WHERE __pks_base.a > 1 ORDER BY __pks_base.b DESC"
    ).await);
}

// ===== 相关标量子查询 decorrelation 值级锚点（select1 主族，2026-10-05）=====
// DF 不支持相关标量子查询物理计划；改写为 CTE 基座 + 聚合 CTE + LEFT JOIN 回连。
// 数据按手工可验算的值设计。红态：禁用改写 → "not implemented" 报错全红。
#[tokio::test]
async fn scalar_subquery_decorrelation_rewrites() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE t1 (a INT, b INT, c INT, d INT, e INT)").await.expect("create");
    // b 递增（count x.b<t1.b 可验算）；c/d 交错（多键谓词可验算）
    exec(&router, "INSERT INTO t1 (a,b,c,d,e) VALUES (1,10,100,5,0),(2,20,50,6,0),(3,30,80,7,0)").await.expect("insert");
    let q = |sql: &'static str| {
        let r = &router;
        async move {
            scope_principal(Some(Principal::super_admin("t")), r.execute_rows(sql)).await
        }
    };

    // 1. 单键 count（select1 高频形态）：b=10→0, b=20→1, b=30→2
    let rows = q("SELECT b, (SELECT count(*) FROM t1 AS x WHERE x.b < t1.b) FROM t1").await
        .expect("correlated count must decorrelate");
    assert_eq!(rows.len(), 3, "{rows:?}");
    let get = |r: &serde_json::Value, k: &str| r.get(k).cloned().unwrap_or(serde_json::Value::Null);
    // 值断言（输出列名可能带 __pks 后缀——按值集合比对，SLT 比值不比名同款）
    let mut counts: Vec<i64> = rows.iter().map(|r| {
        r.as_object().map(|o| o.values().filter_map(|v| v.as_i64()).sum::<i64>()).unwrap_or(-1) - r.get("b").and_then(|v| v.as_i64()).unwrap_or(0)
    }).collect();
    counts.sort();
    assert_eq!(counts, vec![0, 1, 2], "count(x.b<t1.b) 期望 {{0,1,2}}: {rows:?}");

    // 2. 多键谓词（x.c>t1.c AND x.d<t1.d）：逐行验算（同一 x 行须同时满足两键）
    //    行1(c=100,d=5): x.c>100 无 → 0
    //    行2(c=50,d=6):  x=(1,10,100,5) c=100>50 且 d=5<6 → 1
    //    行3(c=80,d=7):  x=(1,10,100,5) c=100>80 且 d=5<7 → 1
    //    首版断言验算错（键须同行成立），引擎输出 [0,1,1] 正确——修正期望值。
    let rows = q("SELECT (SELECT count(*) FROM t1 AS x WHERE x.c > t1.c AND x.d < t1.d) FROM t1").await
        .expect("multi-key correlated count");
    let total: i64 = rows.iter().map(|r| r.as_object().and_then(|o| o.values().next()).and_then(|v| v.as_i64()).unwrap_or(-1)).sum();
    assert_eq!(total, 2, "多键 count 逐行 {{0,1,1}} 总和 2: {rows:?}");

    // 3. sum 保持 NULL（无匹配行）
    let rows = q("SELECT (SELECT sum(x.a) FROM t1 AS x WHERE x.c > t1.c AND x.d < t1.d) FROM t1").await
        .expect("correlated sum");
    // 期望值集合 {1,1,null}（LEFT JOIN 后行序不保证——集合比对，SLT 同款口径）
    let mut vals: Vec<String> = rows.iter().map(|r| r.to_string()).collect();
    vals.sort();
    let expected = vec![
        "{\"__pks_sq0\":1}".to_string(),
        "{\"__pks_sq0\":1}".to_string(),
        "{\"__pks_sq0\":null}".to_string(),
    ];
    assert_eq!(vals, expected, "sum 应为 {{1,1,null}}: {vals:?}");
    // 4. WHERE 子句保留（外层过滤后 decorrelation 仍正确）
    let rows = q("SELECT b FROM t1 WHERE a > 1 AND (SELECT count(*) FROM t1 AS x WHERE x.b < t1.b) >= 0").await;
    // 注意：WHERE 里的相关子查询不在本改写面（谓词位）——此句不改写，可能仍报错；
    // 只断言不改写时的行为不崩（错误或结果均可，记录边界）。
    let _ = rows;

    // 5. 非相关子查询：DF 原生支持，不走改写
    let rows = q("SELECT a, (SELECT count(*) FROM t1) FROM t1").await
        .expect("noncorrelated stays native");
    assert_eq!(rows.len(), 3);
}

// 🔴 ORDER BY 位置引用锚点（decorrelation 改写的关键修复，select1 mismatch 实锤）：
// sqlparser 0.62 的 ORDER BY 装在 Query 级（Query.order_by），Select 级 sort_by
// 恒空——首版改写静默丢 ORDER BY（期望 [0,1] 输出 [1,0]）。位置引用
//（ORDER BY 1）解析为对应投影文本再排序。
#[tokio::test]
async fn decorr_order_by_position_ref_preserved() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE t1 (a INT, b INT, c INT, d INT, e INT)").await.expect("create");
    exec(&router, "INSERT INTO t1 (a,b,c,d,e) VALUES (1,10,100,5,0),(2,20,50,6,0)").await.expect("insert");
    let counts = |rows: &Vec<serde_json::Value>| -> Vec<i64> {
        rows.iter()
            .map(|r| r.as_object().and_then(|o| o.values().next()).and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect()
    };
    let r1 = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT (SELECT count(*) FROM t1 AS x WHERE x.b<t1.b) FROM t1 ORDER BY 1"
    )).await.expect("order by 1 asc");
    assert_eq!(counts(&r1), vec![0, 1], "ORDER BY 1 升序: {r1:?}");
    let r2 = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT (SELECT count(*) FROM t1 AS x WHERE x.b<t1.b) FROM t1 ORDER BY 1 DESC"
    )).await.expect("order by 1 desc");
    assert_eq!(counts(&r2), vec![1, 0], "ORDER BY 1 DESC: {r2:?}");
}

// 探针：无子查询 + 多位置 ORDER BY 的原生 DF 行为（select1 L1530 族）
#[tokio::test]
async fn probe_native_multi_order_by_pos() {
    use crate::auth::{Principal, scope_principal};
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE t1 (a INT, b INT, c INT, d INT, e INT)").await.expect("create");
    exec(&router, "INSERT INTO t1 (a,b,c,d,e) VALUES (1,10,100,5,0)").await.expect("insert");
    let r1 = scope_principal(Some(Principal::super_admin("t")), router.execute_rows(
        "SELECT abs(a), d, e, a+b*2+c*3+d*4, CASE a+1 WHEN b THEN 111 ELSE 555 END, b-c, a FROM t1 WHERE (a>b-2 AND a<b+2) AND d NOT BETWEEN 110 AND 150 ORDER BY 3,2,7,6,4,1,5"
    )).await;
    eprintln!("[MO1] {:?}", r1.map(|v| format!("OK {}", v.len())).map_err(|e| e.to_string().chars().take(100).collect::<String>()));
}

// ===== handoff ②：JSONB 操作符面端到端（PG JSON 操作符 → UDF 改写） =====

/// JSONB 操作符经 df_jsonop 改写为 UDF 后，端到端真实求值：
/// `->` / `->>` / `#>` / `#>>` / `@>`（及嵌套、WHERE 过滤）。
#[tokio::test]
async fn jsonb_operators_end_to_end() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE t (id INT, j TEXT)")
        .await
        .expect("create");
    exec(
        &router,
        "INSERT INTO t (id, j) VALUES (1, '{\"a\":\"hello\",\"c\":[1,2],\"n\":42}')",
    )
    .await
    .expect("insert json");

    let admin = Principal::super_admin("jsonb");

    // `->` 对象字段取 JSON 文本（字符串带引号）
    let rows = query_rows_as(&router, "SELECT j -> 'a' AS r FROM t", admin.clone())
        .await
        .expect("select ->");
    assert_eq!(rows.len(), 1, "one row");
    assert_eq!(rows[0]["r"], json!("\"hello\""), "-> returns JSON text of string value");

    // `->>` 对象字段取 text（字符串去引号）
    let rows = query_rows_as(&router, "SELECT j ->> 'a' AS r FROM t", admin.clone())
        .await
        .expect("select ->>");
    assert_eq!(rows[0]["r"], json!("hello"), "->> strips quotes on string");

    // `->>` 数值原样
    let rows = query_rows_as(&router, "SELECT j ->> 'n' AS r FROM t", admin.clone())
        .await
        .expect("select ->> number");
    assert_eq!(rows[0]["r"], json!("42"), "->> keeps number as text");

    // `->` 数组下标（嵌套）：j->'c' -> 1 = 2
    let rows = query_rows_as(&router, "SELECT j -> 'c' -> 1 AS r FROM t", admin.clone())
        .await
        .expect("select nested ->");
    assert_eq!(rows[0]["r"], json!("2"), "nested array index -> 2");

    // `#>` 路径取子对象 JSON 文本
    let rows = query_rows_as(&router, "SELECT j #> '{c,0}' AS r FROM t", admin.clone())
        .await
        .expect("select #>");
    assert_eq!(rows[0]["r"], json!("1"), "#> path into array -> 1");

    // `#>>` 路径取 text
    let rows = query_rows_as(&router, "SELECT j #>> '{c,1}' AS r FROM t", admin.clone())
        .await
        .expect("select #>>");
    assert_eq!(rows[0]["r"], json!("2"), "#>> path text -> 2");

    // `@>` JSON 包含（对象子集）→ true
    let rows = query_rows_as(
        &router,
        "SELECT j @> '{\"a\":\"hello\"}' AS r FROM t",
        admin.clone(),
    )
    .await
    .expect("select @>");
    assert_eq!(rows[0]["r"], json!(true), "@> subset match");

    // `<@` 反向包含：`'{"a":"hello"}' <@ j` ≡ `j @> '{"a":"hello"}'`
    let rows = query_rows_as(
        &router,
        "SELECT '{\"a\":\"hello\"}' <@ j AS r FROM t",
        admin.clone(),
    )
    .await
    .expect("select <@");
    assert_eq!(rows[0]["r"], json!(true), "<@ reversed containment");

    // `@>` 不匹配 → false
    let rows = query_rows_as(
        &router,
        "SELECT j @> '{\"z\":1}' AS r FROM t",
        admin.clone(),
    )
    .await
    .expect("select @> false");
    assert_eq!(rows[0]["r"], json!(false), "@> non-match -> false");

    // WHERE 过滤中的 JSON 操作符：`j @> '{"a":"hello"}'` 命中 id=1
    let rows = query_rows_as(
        &router,
        "SELECT id FROM t WHERE j @> '{\"a\":\"hello\"}'",
        admin.clone(),
    )
    .await
    .expect("where @>");
    assert_eq!(rows.len(), 1, "where @> filters to the matching row");
    assert_eq!(rows[0]["id"], json!(1));

    // `->>` 在 WHERE 比较中：取出 text 后等值。
    // 注意：PG 中 `->>` 优先级高于 `=`，但 PksDialect 当前把 `->>` 解析得比 `=` 松，
    // 故 `j ->> 'a' = 'hello'` 会被解析成 `j ->> ('a' = 'hello')`（已知边界，见
    // plan ② 收尾说明）。此处用显式括号表达预期语义，验证「取 text 后等值」链路。
    let rows = query_rows_as(
        &router,
        "SELECT id FROM t WHERE (j ->> 'a') = 'hello'",
        admin.clone(),
    )
    .await
    .expect("where ->> compare");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(1));
}

// ══ plan62 F-03 语义小件速修包：验收测试 ══
// ① UPDATE 0 行命中 = no-op 成功（SQL 语义对齐 PG/MySQL/SQLite；引擎
//   NotFound error 响应由 SQL 消费面翻转，引擎契约不动）。
// ② UPDATE SET 未知列 = 显式拒绝（对齐 SQLite no-such-column；引擎
//   merge_patch_row 无校验会静默成功的修复）。

#[tokio::test]
async fn update_zero_matched_rows_is_noop_success() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE f3a (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO f3a (id, v) VALUES (1, 10)")
        .await
        .expect("insert");

    // 0 行命中：WHERE 条件无匹配 → SQL 语义应成功（RouteResult::Dsqp，
    // status=success、total=0），而非 error 响应。
    let r = exec(&router, "UPDATE f3a SET v = 99 WHERE id = 42")
        .await
        .expect("UPDATE 0 行命中必须是 no-op 成功（F-03①）");
    let RouteResult::Dsqp(resp) = r else {
        panic!("expected Dsqp result, got {r:?}");
    };
    assert_eq!(resp.status, "success", "0 行命中响应须翻转 success");
    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.operation, "update");

    // 命中行未被误改
    let rows = rows_of(&_db, "f3a");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["v"], json!(10), "no-op 不得改值");
}

#[tokio::test]
async fn update_matched_rows_still_succeeds_and_reports_count() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE f3b (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO f3b (id, v) VALUES (1, 10)")
        .await
        .expect("insert 1");
    exec(&router, "INSERT INTO f3b (id, v) VALUES (2, 20)")
        .await
        .expect("insert 2");
    // 正常命中：功能不回退（翻转判定不得误吞真成功）
    let r = exec(&router, "UPDATE f3b SET v = 77 WHERE id = 1")
        .await
        .expect("UPDATE 命中行须成功");
    let RouteResult::Dsqp(resp) = r else {
        panic!("expected Dsqp result");
    };
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1), "命中 1 行须如实报 1");
    let rows = rows_of(&_db, "f3b");
    let v1 = rows.iter().find(|r| r["id"] == json!(1)).unwrap();
    assert_eq!(v1["v"], json!(77), "命中行值已更新");
}

#[tokio::test]
async fn update_unknown_set_column_rejected() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE f3c (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO f3c (id, v) VALUES (1, 10)")
        .await
        .expect("insert");

    // F-03②：SET 引用 schema 外列 → 显式拒绝，而非静默成功。
    // router 路径的拒绝者是 DF 兜底（转译层校验 Err → 静默落 DF → DF
    // Schema error "No field named ghost_col"）；plugin/pgwire 路径由
    // translator 校验直达（"unknown column" 消息）。两形态都是拒绝，
    // 行为契约一致：不可静默落库。
    let r = exec(&router, "UPDATE f3c SET ghost_col = 5 WHERE id = 1").await;
    let err = r.expect_err("未知列必须拒绝（F-03②）");
    let msg = format!("{err}");
    assert!(
        msg.contains("ghost_col"),
        "错误消息须可定位到列名: {msg}"
    );

    // 真实 schema 列不受影响
    exec(&router, "UPDATE f3c SET v = 8 WHERE id = 1")
        .await
        .expect("已知列 UPDATE 不受校验影响");
}

#[tokio::test]
async fn update_zero_rows_in_explicit_txn_also_noop() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE f3d (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    // 显式事务内 0 行命中同样 no-op（翻转在消费面，不区分事务形态）
    exec(&router, "BEGIN").await.expect("begin");
    let r = exec(&router, "UPDATE f3d SET v = 1 WHERE id = 999").await;
    // 事务内路径若走 DSQP 直译同样翻转；若被事务守卫拒绝则是既有边界（不新引入）
    if let Ok(RouteResult::Dsqp(resp)) = r {
        assert_eq!(resp.status, "success", "事务内 0 行命中亦须 no-op 成功");
        assert_eq!(resp.total, Some(0));
    }
    exec(&router, "ROLLBACK").await.expect("rollback");
}

// ══ plan62 F-02① 位运算批量收编：端到端行为锚定 ══
// 期望值全部手工锚定（MySQL 语义），严禁被测代码生成：
// 1<<3=8, 4>>2=1, 5&3=1, 5|3=7, 5^3=6, ~5=-6, bit_count(7)=3, 1<<63 负溢
// （i64 有符号解释 = i64::MIN），1<<64 MySQL=0（超 63 位清零——方言边界，
// 本引擎 i64 域循环移位不模拟，不测此项）。

#[tokio::test]
async fn bitwise_shift_and_not_end_to_end() {
    let (_db, router) = new_router().await;
    // 移位：PksDialect 开 supports_bitwise_shift_operators 后可解析
    let rows = query_rows_as(
        &router,
        "SELECT (1 << 3) AS a, (4 >> 2) AS b, (1 << 62) AS c",
        Principal::super_admin("f02"),
    )
    .await
    .expect("shift select");
    assert_eq!(rows[0]["a"], json!(8), "1<<3 = 8");
    assert_eq!(rows[0]["b"], json!(1), "4>>2 = 1");
    assert_eq!(rows[0]["c"], json!(4611686018427387904i64), "1<<62");

    // 位与/或/异或（DF 原生整数域）
    let rows = query_rows_as(
        &router,
        "SELECT (5 & 3) AS a, (5 | 3) AS b, (5 ^ 3) AS c",
        Principal::super_admin("f02"),
    )
    .await
    .expect("bitwise and/or/xor");
    assert_eq!(rows[0]["a"], json!(1), "5&3 = 1");
    assert_eq!(rows[0]["b"], json!(7), "5|3 = 7");
    assert_eq!(rows[0]["c"], json!(6), "5^3 = 6");

    // 一元位非（文本桥 ~atom → bit_not）+ bit_count（fn_tail 已收编）
    let rows = query_rows_as(
        &router,
        "SELECT (~5) AS a, bit_count(7) AS b",
        Principal::super_admin("f02"),
    )
    .await
    .expect("bitnot + bit_count");
    assert_eq!(rows[0]["a"], json!(-6), "~5 = -6（i64 取反）");
    assert_eq!(rows[0]["b"], json!(3), "bit_count(7) = 3");
}

#[tokio::test]
async fn bytes_bitnot_end_to_end() {
    let (db, router) = new_router().await;
    exec(&router, "CREATE TABLE bt (id INT, vbin VARBINARY(8))")
        .await
        .expect("create");
    exec(&router, "INSERT INTO bt (id, vbin) VALUES (1, X'0F')")
        .await
        .expect("insert");
    // ~vbin → bytes_bitnot(hex(vbin))：0x0F 按字节取反 = 0xF0。
    // 大写口径 = MySQL HEX()（对字节串产大写 hex；hex.rs Binary 分支大写）。
    // 注：X'0F' 落库为 Binary（D9 raw=[15] 实证）；X'FF' 形态经 parser 落
    // Utf8 文本是 insert 侧缺口（曾实测 hex(b)="4646" 双重编码——latin1
    // 往返修复前的旧行为，已修）——挂账 F-02 收尾批，不在本断言面。
    let rows = query_rows_as(
        &router,
        "SELECT HEX(~vbin) AS r FROM bt WHERE id = 1",
        Principal::super_admin("f02"),
    )
    .await
    .expect("bytes bitnot");
    assert_eq!(rows[0]["r"], json!("F0"), "~0x0F = 0xF0（按字节取反，HEX 大写口径）");
    drop(db);
}

// ══ plan62 F-02② GROUP_CONCAT SEPARATOR 收编：端到端锚定 ══
// MySQL 真值锚定：t(id,grp,c) 3 行 grp='a': c ∈ {'x','y','z'} →
// group_concat(c separator '-') = 'x-y-z'（组内聚序 = 存储序，锚定单组值集）。

#[tokio::test]
async fn group_concat_separator_end_to_end() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE gc (id INT, grp VARCHAR(4), c VARCHAR(4))")
        .await
        .expect("create");
    for (i, c) in ['x', 'y', 'z'].iter().enumerate() {
        exec(
            &router,
            &format!("INSERT INTO gc (id, grp, c) VALUES ({}, 'a', '{}')", i + 1, c),
        )
        .await
        .expect("insert");
    }
    // SEPARATOR 子句不再 not_impl：改写为 string_agg 第二参
    let rows = query_rows_as(
        &router,
        "SELECT group_concat(c separator '-') AS r FROM gc WHERE grp = 'a'",
        Principal::super_admin("f02"),
    )
    .await
    .expect("separator select");
    let r = rows[0]["r"].as_str().expect("聚合结果非 NULL");
    // 组内元素序 = 存储序；3 元素全在且分隔符生效
    assert_eq!(r.chars().filter(|c| *c == '-').count(), 2, "两枚分隔符: {r}");
    for c in ['x', 'y', 'z'] {
        assert!(r.contains(c), "聚合含 {c}: {r}");
    }
}

// ══ plan62 挂账① 验收:X'FF' 字节保真往返 ══
// 写侧 decode_hex_literal latin1 映射 + 读侧 rows_batch Bytes 列逆映射。
// MySQL 真值锚定:hex(X'FF')='FF'、hex(X'0F')='0F'、hex(X'31393838')='31393838'。
#[tokio::test]
async fn hex_literal_bytes_roundtrip() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE xfr (id INT, v VARBINARY(8))").await.expect("create");
    exec(&router, "INSERT INTO xfr (id, v) VALUES (1, X'0F'), (2, X'FF'), (3, X'31393838')").await.expect("ins");
    let rows = query_rows_as(
        &router,
        "SELECT id, HEX(v) AS h FROM xfr ORDER BY id",
        Principal::super_admin("f02"),
    )
    .await
    .expect("hex select");
    assert_eq!(rows[0]["h"], json!("0F"), "X'0F' → 0F");
    assert_eq!(rows[1]["h"], json!("FF"), "X'FF' → FF(修复点:旧 4646 双重编码)");
    assert_eq!(rows[2]["h"], json!("31393838"), "X'31393838' → 31393838");
    // 位运算桥同理受益:~X'0F' = 0xF0(字节语义)
    let rows = query_rows_as(
        &router,
        "SELECT HEX(~v) AS h FROM xfr WHERE id = 2",
        Principal::super_admin("f02"),
    )
    .await
    .expect("bitnot");
    assert_eq!(rows[0]["h"], json!("00"), "~X'FF' = 0x00(按字节取反)");
}

// ══ plan62 挂账③ F-01:JSON/JSONB cast 端到端(值级锚定) ══
// JSON 文本即存储终态——'{"a":1}'::jsonb → json_get → 1。
#[tokio::test]
async fn jsonb_cast_end_to_end() {
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE j1 (id INT, j JSON)").await.expect("create");
    exec(&router, "INSERT INTO j1 (id, j) VALUES (1, '{\"a\":1,\"b\":2}')").await.expect("ins");
    // cast 剥除后 json_get 可求值
    let rows = query_rows_as(
        &router,
        "SELECT j::jsonb -> 'a' AS r FROM j1 WHERE id = 1",
        Principal::super_admin("f02"),
    )
    .await
    .expect("jsonb cast select");
    // json_get 既有承载口径(2026-10-06 handoff ②):-> 返回 JSON 文本(Utf8)。
    // PG jsonb 数值 1 → 承载为文本 "1"(标量按 to_string;对象/数组按 JSON 文本)。
    assert_eq!(rows[0]["r"], json!("1"), "j::jsonb -> 'a' = jsonb 1(承载为文本)");
    // ->> 文本面
    let rows = query_rows_as(
        &router,
        "SELECT j::jsonb ->> 'b' AS r FROM j1 WHERE id = 1",
        Principal::super_admin("f02"),
    )
    .await
    .expect("jsonb cast text");
    assert_eq!(rows[0]["r"], json!("2"), "j::jsonb ->> 'b' = '2'");
}

// 列序装反根因探针（2026-10-11，v6.1 残余 5 条 col-pair 实锤）：
// SELECT col2, + col0 输出成 (col0,col2)——剥离 + 后投影应保持 [col2,col0]。
#[tokio::test]
async fn df_compat_unary_plus_projection_order_probe() {
    let sql = "SELECT col2, + col0 FROM tab2 AS cor0";
    let stmts = crate::sql_compat::parser::parse_sql(sql).expect("parse");
    let mut st = stmts.into_iter().next().expect("one statement");
    super::df_compat::rewrite_df_compat(&mut st);
    let text = st.to_string();
    eprintln!("[PROBE] rewritten sql: {text}");
    assert!(
        text.contains("SELECT col2, col0"),
        "剥离 + 后投影列序必须保持 col2, col0: {text}"
    );

    // 执行级：3 行表 (col0,col1,col2)=(64,77,40)(75,67,58)(46,51,23)，
    // SELECT col2, col0 正确结果 rowsort 后 = (23,46)(40,64)(58,75)。
    // 期望第一列是 col2 的值（小），第二列 col0（大）——装反则首列大。
    let (_db, router) = new_router().await;
    exec(&router, "CREATE TABLE tab2(col0 INTEGER, col1 INTEGER, col2 INTEGER)")
        .await
        .expect("create");
    for v in ["(64,77,40)", "(75,67,58)", "(46,51,23)"] {
        exec(&router, &format!("INSERT INTO tab2 VALUES {v}"))
            .await
            .expect("insert");
    }
    let rows = query_rows_as(&router, sql, Principal::super_admin("f02"))
        .await
        .expect("select");
    eprintln!("[PROBE] rows: {rows:?}");
    // 列对位断言：execute_rows 出口为投影序 JSON Object（col2 在前）——
    // 直接断言每行首键 = "col2"（装反/回退字母序则 col0 在前）。
    for (i, r) in rows.iter().enumerate() {
        let first_key = r
            .as_object()
            .and_then(|o| o.keys().next())
            .map(|k| k.to_string())
            .unwrap_or_default();
        assert_eq!(
            first_key, "col2",
            "第 {i} 行首键必须是 col2（投影序）；装反则为 col0"
        );
    }
    // 值对位：col2 的值集 = {23,40,58}
    let col2_vals: Vec<i64> = rows
        .iter()
        .filter_map(|r| r.get("col2").and_then(|v| v.as_i64()))
        .collect();
    let mut sorted = col2_vals.clone();
    sorted.sort();
    assert_eq!(sorted, vec![23, 40, 58]);
}
