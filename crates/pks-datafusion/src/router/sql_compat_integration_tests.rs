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

async fn new_router() -> (Arc<PksDb>, PksSqlRouter) {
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
