//! BATCH-39 探针：enum CREATE 是否半提交（建表成功但语句报错）。
#[cfg(feature = "sql-full")]
#[tokio::main]
async fn main() {
    use pks_db::auth::{scope_principal, Principal};
    use pks_db::PksDb;
    use std::sync::Arc;

    async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Result<Vec<serde_json::Value>, String> {
        let sql_owned = sql.to_string();
        scope_principal(Some(Principal::super_admin("diag")), async move {
            router.execute_rows(&sql_owned).await
        })
        .await
        .map_err(|e| e.to_string())
    }

    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    // 第一条：enum CREATE（语料期望 error——报错但表建没建？）
    println!("1: {:?}", run(&router, "create table t1(a enum('foo','bar') default 'foo' not null)").await.err());
    // 第二条：同表重建（语料期望 ok——若 1 半提交则撞 exists）
    println!("2: {:?}", run(&router, "CREATE TABLE t1 ( b char(250) )").await.err());
    // 能否 SELECT 到半建的表
    println!("3: {:?}", run(&router, "select * from t1").await.err());
    // BATCH-39 补：charset 变体（utf32 主键）+ partition 语法是否也"实际成功"
    let db2 = PksDb::open_memory().expect("open_memory");
    let r2 = pks_db::datafusion::PksSqlRouter::new(Arc::new(db2.clone()));
    println!("4: {:?}", run(&r2, "create table t1 (a varchar(334) character set utf32 primary key)").await.err());
    let db3 = PksDb::open_memory().expect("open_memory");
    let r3 = pks_db::datafusion::PksSqlRouter::new(Arc::new(db3.clone()));
    println!("5: {:?}", run(&r3, "create table t1 (a int) partition by list (a) ( partition p0 values in (1))").await.err());
    let db4 = PksDb::open_memory().expect("open_memory");
    let r4 = pks_db::datafusion::PksSqlRouter::new(Arc::new(db4.clone()));
    println!("6: {:?}", run(&r4, "create table t1 (a varchar(5)) partition by range columns (a) ( partition p0 values less than (5))").await.err());
}
