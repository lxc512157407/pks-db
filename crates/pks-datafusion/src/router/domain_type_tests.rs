//! CREATE DOMAIN / CREATE TYPE 测试。
//!
//! 契约（对着"sqlparser 能解析、router 无分支 → 落 DF 兜底报 not implemented"）：
//! 1. `CREATE DOMAIN` 登记后可用作列类型，列解糖成基类型；
//! 2. 域的 CHECK（`VALUE > 0`）落到列上并**真的拒绝**违规写（走既有 CHECK 链路）；
//! 3. `CREATE TYPE ... AS ENUM` 也可用作列类型，值域 CHECK 生效；
//! 4. 不支持的形态（Composite / Range / 限定名）诚实拒绝，不静默接受；
//! 5. DROP DOMAIN / DROP TYPE 生效，重复创建报错，IF EXISTS 容忍缺失。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use serde_json::json;
use std::sync::Arc;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("domain-test")),
        async { router.execute(sql).await },
    )
    .await
}

async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    scope_principal(
        Some(Principal::super_admin("domain-test")),
        async { router.execute_rows(sql).await },
    )
    .await
    .expect("execute_rows")
}

fn new_pair() -> (Arc<PksDb>, PksSqlRouter) {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    (db, router)
}

#[tokio::test]
async fn domain_column_resolves_to_base_type() {
    let (db, router) = new_pair();
    exec(&router, "CREATE DOMAIN pos AS INT CHECK (VALUE > 0)")
        .await
        .expect("create domain");
    exec(&router, "CREATE TABLE t (a pos)")
        .await
        .expect("create table with domain column");

    // 列类型必须是解糖后的基类型（I64），不能残留自定义类型名
    let def = db.get_entity("t").expect("entity t");
    let col = def
        .fields
        .iter()
        .find(|f| f.name == "a")
        .expect("column a");
    assert!(
        matches!(col.field_type, crate::entity::field::FieldType::I64),
        "域列须解糖成基类型 I64，实际 {:?}",
        col.field_type
    );
    // 域 CHECK 落到表级 checks（VALUE 已替换为列名 a）
    let exprs: Vec<String> = def.checks.values().map(|c| c.expr.clone()).collect();
    assert!(
        exprs.iter().any(|e| e.contains('a') && e.contains("0")),
        "域 CHECK 须落到表级约束: {exprs:?}"
    );
}

#[tokio::test]
async fn domain_check_actually_rejects_violating_write() {
    let (db, router) = new_pair();
    exec(&router, "CREATE DOMAIN pos AS INT CHECK (VALUE > 0)")
        .await
        .expect("create domain");
    exec(&router, "CREATE TABLE t (a pos)")
        .await
        .expect("create table");

    exec(&router, "INSERT INTO t (a) VALUES (5)")
        .await
        .expect("合法值必须写入");
    let got = rows(&router, "SELECT * FROM t").await;
    assert_eq!(got[0]["a"], json!(5), "写入值: {got:?}");

    // 违反域约束 → 必须被拒（证明 CHECK 是真的，不是只存了元数据）
    let e = exec(&router, "INSERT INTO t (a) VALUES (-1)")
        .await
        .expect_err("负值必须被域 CHECK 拒绝");
    assert!(
        e.to_string().to_uppercase().contains("CHECK"),
        "错误须点明 CHECK: {e}"
    );
    let _ = db;
}

#[tokio::test]
async fn create_type_enum_is_usable_as_column_type() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy')")
        .await
        .expect("create type enum");
    exec(&router, "CREATE TABLE t (m mood)")
        .await
        .expect("create table with enum type");

    exec(&router, "INSERT INTO t (m) VALUES ('happy')")
        .await
        .expect("合法枚举值");
    let got = rows(&router, "SELECT * FROM t").await;
    assert_eq!(got[0]["m"], json!("happy"), "枚举值: {got:?}");

    // 值域 CHECK 生效：非枚举值必须被拒
    let e = exec(&router, "INSERT INTO t (m) VALUES ('angry')")
        .await
        .expect_err("非枚举值必须被拒");
    assert!(
        e.to_string().to_uppercase().contains("CHECK"),
        "错误须点明 CHECK: {e}"
    );
    let _ = db;
}

#[tokio::test]
async fn unsupported_type_shapes_are_honestly_rejected() {
    let (_db, router) = new_pair();
    for sql in [
        "CREATE TYPE addr AS (street TEXT, zip TEXT)",
        "CREATE TYPE r AS RANGE (subtype = INT)",
    ] {
        let e = exec(&router, sql)
            .await
            .expect_err(&format!("须诚实拒绝: {sql}"));
        let msg = e.to_string();
        assert!(
            msg.to_uppercase().contains("NOT SUPPORTED"),
            "错误须点明 not supported: {msg}"
        );
    }
}

#[tokio::test]
async fn duplicate_and_drop_semantics() {
    let (_db, router) = new_pair();
    exec(&router, "CREATE DOMAIN d AS INT")
        .await
        .expect("first create domain");
    let e = exec(&router, "CREATE DOMAIN d AS INT")
        .await
        .expect_err("重复建域须报错");
    assert!(e.to_string().contains("already exists"), "{e}");

    exec(&router, "DROP DOMAIN d").await.expect("drop domain");
    let e = exec(&router, "DROP DOMAIN d")
        .await
        .expect_err("删不存在的域须报错");
    assert!(e.to_string().contains("does not exist"), "{e}");
    exec(&router, "DROP DOMAIN IF EXISTS d")
        .await
        .expect("IF EXISTS 容忍缺失");
    // 删掉之后重新可建（注册表真摘除，不是只标记）
    exec(&router, "CREATE DOMAIN d AS INT")
        .await
        .expect("删除后可重建");
}

#[tokio::test]
async fn qualified_domain_name_is_rejected() {
    let (_db, router) = new_pair();
    let e = exec(&router, "CREATE DOMAIN s.d AS INT")
        .await
        .expect_err("限定域名须拒绝");
    assert!(e.to_string().contains("schema-qualified"), "{e}");
}

/// 红绿举证：不建域直接用同名类型时，该列类型应当**不是**解糖结果
/// （证明"解糖发生在建表期且依赖注册表"这条链路是 load-bearing）。
#[tokio::test]
async fn red_probe_column_without_domain_registration() {
    let (db, router) = new_pair();
    // 未 CREATE DOMAIN 就用 pos 作列类型：保留 Custom 形态，由既有转换函数处理
    // （要么报错、要么兜底类型），但**不应**凭空产生域 CHECK。
    let r = exec(&router, "CREATE TABLE t (a pos)").await;
    match r {
        Ok(_) => {
            let def = db.get_entity("t").expect("entity");
            assert!(
                def.checks.is_empty(),
                "未注册的域不得凭空产生 CHECK: {:?}",
                def.checks.keys().collect::<Vec<_>>()
            );
        }
        Err(_) => {
            // 拒绝也是可接受结果（未注册类型名）
        }
    }
}

/// plan65 S22：域 `NOT NULL`（sqlparser 无 AST 落点，parse_sql 前文本层折成
/// `CHECK (VALUE IS NOT NULL)`，extract_domain_constraints 识别回填 not_null）
/// 端到端：建域 → 建表解糖成基类型 + 列级 NOT NULL → NULL 写被拒、合法写放行。
#[tokio::test]
async fn domain_not_null_rejects_null_write() {
    let (db, router) = new_pair();
    exec(&router, "CREATE DOMAIN nn AS INT NOT NULL")
        .await
        .expect("create domain with NOT NULL");
    exec(&router, "CREATE TABLE t (a nn)")
        .await
        .expect("create table with not-null domain column");

    // 解糖成基类型 I64 + 列级 NOT NULL（DomainDef.not_null 回填生效）
    let def = db.get_entity("t").expect("entity t");
    let col = def
        .fields
        .iter()
        .find(|f| f.name == "a")
        .expect("column a");
    assert!(
        matches!(col.field_type, crate::entity::field::FieldType::I64),
        "域列须解糖成基类型 I64，实际 {:?}",
        col.field_type
    );
    assert!(!col.nullable, "域 NOT NULL 须落到列级 nullable=false");
    // 折叠出的 CHECK 不重复落库（not_null 链路已覆盖，避免双求值）
    assert!(
        def.checks.is_empty(),
        "NOT NULL 不应再落一条 CHECK: {:?}",
        def.checks.keys().collect::<Vec<_>>()
    );

    exec(&router, "INSERT INTO t (a) VALUES (5)")
        .await
        .expect("合法值必须写入");
    let got = rows(&router, "SELECT * FROM t").await;
    assert_eq!(got[0]["a"], json!(5), "写入值: {got:?}");

    let e = exec(&router, "INSERT INTO t (a) VALUES (NULL)")
        .await
        .expect_err("NULL 必须被域 NOT NULL 拒绝");
    assert!(
        e.to_string().to_uppercase().contains("NULL"),
        "错误须点明 NOT NULL: {e}"
    );
}
