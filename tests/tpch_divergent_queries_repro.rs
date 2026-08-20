//! TPC-H 4 条查询行数分叉复现（2026-08-21 统一口径重跑发现，PKS 路径 vs DataFusion
//! 裸地板同数据分叉——静默错误结果，无报错只是行数错）：
//! - Q11: HAVING SUM(...) > (标量子查询)        PKS 0 行 vs 地板 1362 行
//! - Q15: 视图别名 JOIN + 总额=MAX 标量子查询    PKS 500 行 vs 地板 1 行
//! - Q18: IN (GROUP BY + HAVING SUM>300)        PKS 0 行 vs 地板 11 行
//! - Q22: SUBSTRING + NOT EXISTS 相关子查询      PKS 0 行 vs 地板 7 行
//!
//! 策略：小数据集逐特征最小化。分模块跑：
//! `cargo test --test tpch_divergent_queries_repro --features sql-full -- --test-threads=1`

#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// 建表：id 自增代理主键 + 指定字段（与 TPC-H bench 建表方式同构）。
fn create_table(db: &PksDb, name: &str, fields: &[(&str, FieldType)]) {
    let entity = EntityDef {
        table_name: name.to_string(),
        fields: {
            let mut v: Vec<FieldDef> = vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }];
            v.extend(fields.iter().map(|(n, t)| FieldDef {
                name: n.to_string(),
                field_type: t.clone(),
                primary_key: false,
                ..Default::default()
            }));
            v
        },
        ..Default::default()
    };
    db.create_table(entity).unwrap_or_else(|e| panic!("create {name}: {e:?}"));
}

async fn insert_row(db: &PksDb, table: &str, row: serde_json::Value) {
    use pks_db::auth::{Principal, scope_principal};
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: row,
        ..Default::default()
    };
    // RBAC fail-closed：anonymous 无 Insert 权，测试以 super_admin 身份写
    let resp = scope_principal(Some(Principal::super_admin("tpch-repro")), async {
        db.execute_async(req).await
    })
    .await
    .expect("insert failed");
    assert_eq!(resp.status, "success", "insert error: {:?}", resp.error);
}

async fn run(ctx: &PksSessionContext, sql: &str) -> usize {
    let batches = ctx.sql(sql).await.unwrap_or_else(|e| panic!("SQL failed: {sql} -> {e}"));
    batches.iter().map(|b| b.num_rows()).sum()
}

/// Q18 特征：WHERE col IN (SELECT ... GROUP BY x HAVING SUM(y) > 阈值)
/// 订单 A 数量合计 400（>300 入选）、B 合计 100（落选）→ 外层应 1 行。
#[tokio::test]
async fn q18_feature_in_subquery_having_sum() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "orders", &[("o_orderkey", FieldType::I64), ("o_custkey", FieldType::I64)]);
    create_table(&db, "lineitem", &[("l_orderkey", FieldType::I64), ("l_quantity", FieldType::Decimal { precision: 15, scale: 2 })]);
    insert_row(&db, "orders", json!({"o_orderkey": 1, "o_custkey": 10})).await;
    insert_row(&db, "orders", json!({"o_orderkey": 2, "o_custkey": 20})).await;
    insert_row(&db, "lineitem", json!({"l_orderkey": 1, "l_quantity": "250.00"})).await;
    insert_row(&db, "lineitem", json!({"l_orderkey": 1, "l_quantity": "150.00"})).await;
    insert_row(&db, "lineitem", json!({"l_orderkey": 2, "l_quantity": "100.00"})).await;

    let ctx = PksSessionContext::new(&db);
    // 子查询独立验证：只返回 orderkey=1
    let sub = run(
        &ctx,
        "SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300",
    )
    .await;
    assert_eq!(sub, 1, "子查询本身应 1 行");

    let n = run(
        &ctx,
        "SELECT o_orderkey FROM orders WHERE o_orderkey IN (\
             SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300)",
    )
    .await;
    assert_eq!(n, 1, "Q18 特征：IN+HAVING 聚合子查询应 1 行，实得 {n}");
}

/// Q11 特征：HAVING SUM(a*b) > (SELECT SUM(a*b) * 0.0001 FROM ...)
/// 单组 SUM=1000，阈值 0.2 → 应返回 1 行。
#[tokio::test]
async fn q11_feature_having_scalar_subquery() {
    let db = PksDb::open_memory().expect("open");
    create_table(
        &db,
        "partsupp",
        &[("ps_partkey", FieldType::I64), ("ps_availqty", FieldType::I64), ("ps_supplycost", FieldType::Decimal { precision: 15, scale: 2 })],
    );
    insert_row(&db, "partsupp", json!({"ps_partkey": 1, "ps_availqty": 1000, "ps_supplycost": "1.00"})).await;

    let ctx = PksSessionContext::new(&db);
    let n = run(
        &ctx,
        "SELECT ps_partkey, SUM(ps_supplycost * ps_availqty) AS value \
         FROM partsupp GROUP BY ps_partkey \
         HAVING SUM(ps_supplycost * ps_availqty) > (\
             SELECT SUM(ps_supplycost * ps_availqty) * 0.0001 FROM partsupp)",
    )
    .await;
    assert_eq!(n, 1, "Q11 特征：HAVING 对标量子查询，1000 > 0.2 应 1 行，实得 {n}");
}

/// Q15 特征：JOIN (聚合子查询别名) + WHERE col = (SELECT MAX(...) FROM (聚合子查询))
/// 单 supplier 单 lineitem，total_revenue 唯一 → 恰 1 行。
#[tokio::test]
async fn q15_feature_join_agg_view_scalar_max() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "supplier", &[("s_suppkey", FieldType::I64), ("s_name", FieldType::String)]);
    create_table(
        &db,
        "lineitem",
        &[("l_suppkey", FieldType::I64), ("l_extendedprice", FieldType::Decimal { precision: 15, scale: 2 }), ("l_discount", FieldType::Decimal { precision: 15, scale: 2 })],
    );
    insert_row(&db, "supplier", json!({"s_suppkey": 1, "s_name": "acme"})).await;
    insert_row(&db, "lineitem", json!({"l_suppkey": 1, "l_extendedprice": "100.00", "l_discount": "0.10"})).await;

    let ctx = PksSessionContext::new(&db);
    let n = run(
        &ctx,
        "SELECT s_suppkey, total_revenue FROM supplier \
         JOIN (SELECT l_suppkey AS supplier_no, SUM(l_extendedprice * (1 - l_discount)) AS total_revenue \
               FROM lineitem GROUP BY l_suppkey) AS revenue_view \
         ON s_suppkey = supplier_no \
         WHERE total_revenue = (\
             SELECT MAX(total_revenue) FROM (\
                 SELECT SUM(l_extendedprice * (1 - l_discount)) AS total_revenue \
                 FROM lineitem GROUP BY l_suppkey) AS max_revenue)",
    )
    .await;
    assert_eq!(n, 1, "Q15 特征：JOIN+标量MAX 应 1 行，实得 {n}");
}

/// Q22 特征：SUBSTRING(col,1,2) IN (...) AND NOT EXISTS (相关子查询)
/// 客户 1 电话 '10-...' 无订单（入选）、客户 2 电话 '11-...' 有订单（排除）→ 应 1 行。
#[tokio::test]
async fn q22_feature_substring_not_exists() {
    let db = PksDb::open_memory().expect("open");
    create_table(
        &db,
        "customer",
        &[("c_custkey", FieldType::I64), ("c_phone", FieldType::String), ("c_acctbal", FieldType::Decimal { precision: 15, scale: 2 })],
    );
    create_table(&db, "orders", &[("o_orderkey", FieldType::I64), ("o_custkey", FieldType::I64)]);
    insert_row(&db, "customer", json!({"c_custkey": 1, "c_phone": "10-555-0001", "c_acctbal": "5000.00"})).await;
    insert_row(&db, "customer", json!({"c_custkey": 2, "c_phone": "11-555-0002", "c_acctbal": "6000.00"})).await;
    insert_row(&db, "orders", json!({"o_orderkey": 100, "o_custkey": 2})).await;

    let ctx = PksSessionContext::new(&db);
    let n = run(
        &ctx,
        "SELECT c_custkey FROM customer \
         WHERE SUBSTRING(c_phone, 1, 2) IN ('10', '11') \
           AND NOT EXISTS (SELECT 1 FROM orders WHERE o_custkey = c_custkey)",
    )
    .await;
    assert_eq!(n, 1, "Q22 特征：SUBSTRING+NOT EXISTS 应 1 行（客户1），实得 {n}");
}

/// 诊断：Decimal 值经存储往返后 SUM 是否正确。逐步打印：
/// ① 裸 SELECT 值 ② SUM 值 ③ HAVING 比较
#[tokio::test]
async fn diag_decimal_sum_steps() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "lineitem", &[("l_orderkey", FieldType::I64), ("l_quantity", FieldType::Decimal { precision: 15, scale: 2 })]);
    insert_row(&db, "lineitem", json!({"l_orderkey": 1, "l_quantity": "250.00"})).await;
    insert_row(&db, "lineitem", json!({"l_orderkey": 1, "l_quantity": "150.00"})).await;

    let ctx = PksSessionContext::new(&db);
    let batches = ctx.sql("SELECT l_quantity FROM lineitem").await.expect("raw select");
    eprintln!("① 裸值 schema: {:?}", batches[0].schema());
    for b in &batches {
        eprintln!("① 裸值: {:?}", b.columns().first().map(|c| format!("{c:?}")));
    }

    let batches = ctx.sql("SELECT SUM(l_quantity) FROM lineitem").await.expect("sum");
    eprintln!("② SUM: {:?}", batches[0].columns().first().map(|c| format!("{c:?}")));

    let batches = ctx
        .sql("SELECT l_orderkey, SUM(l_quantity) AS s FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300")
        .await
        .expect("having");
    eprintln!("③ HAVING 行数: {}", batches.iter().map(|b| b.num_rows()).sum::<usize>());
    for b in &batches {
        eprintln!("③ HAVING: {:?}", b.columns().first().map(|c| format!("{c:?}")));
    }

    // 对照：Int 字段同样语句
    create_table(&db, "li_int", &[("l_orderkey", FieldType::I64), ("l_quantity", FieldType::I64)]);
    insert_row(&db, "li_int", json!({"l_orderkey": 1, "l_quantity": 250})).await;
    insert_row(&db, "li_int", json!({"l_orderkey": 1, "l_quantity": 150})).await;
    let n = run(&ctx, "SELECT l_orderkey FROM li_int GROUP BY l_orderkey HAVING SUM(l_quantity) > 300").await;
    eprintln!("④ Int 对照 HAVING 行数: {n}");
}

/// 二分诊断：DSQP Select 直读（绕过 DataFusion），看存储层读出的 Decimal 原始值。
#[tokio::test]
async fn diag_dsqp_raw_decimal_readback() {
    use pks_db::auth::{Principal, scope_principal};
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "li_dec", &[("l_orderkey", FieldType::I64), ("l_quantity", FieldType::Decimal { precision: 15, scale: 2 })]);
    insert_row(&db, "li_dec", json!({"l_orderkey": 1, "l_quantity": "250.00"})).await;

    let resp = scope_principal(Some(Principal::super_admin("diag")), async {
        db.execute_async(DsqpRequest {
            operation: DsqpOperation::Select,
            table: "li_dec".into(),
            fields: [("li_dec".to_string(), vec!["l_orderkey".to_string(), "l_quantity".to_string()])]
                .into_iter()
                .collect(),
            ..Default::default()
        })
        .await
    })
    .await
    .expect("select");
    assert_eq!(resp.status, "success", "{:?}", resp.error);
    eprintln!("⑤ DSQP 原始读回: {}", serde_json::to_string_pretty(&resp.data).unwrap());
}
