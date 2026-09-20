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
        cluster_by: None,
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

/// Q17 特征值级复现：相关子查询 AVG 按 p_partkey 关联。
/// 数据：part1 quantity [1, 100]（per-key AVG=50.5，阈值 10.1 → 仅 1 入选）
///       part2 quantity [5]（AVG=5，阈值 1 → 不入选）
/// 期望 SUM(extendedprice)=10（仅 part1 的 qty=1 行，price=10）→ /7 = 1.428571
/// 若退化为全表 AVG(35.33，阈值 7.07)：part2 的 qty=5 也入选 → SUM=20 → /7 = 2.857（可区分）。
#[tokio::test]
async fn q17_feature_correlated_avg_value() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "part17", &[("p_partkey", FieldType::I64), ("p_brand", FieldType::String), ("p_container", FieldType::String)]);
    create_table(&db, "li17", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::I64), ("l_extendedprice", FieldType::F64)]);
    for (pk, qty) in [(1, 1), (1, 100), (2, 5)] {
        insert_row(&db, "li17", json!({"l_partkey": pk, "l_quantity": qty, "l_extendedprice": 10.0})).await;
    }
    insert_row(&db, "part17", json!({"p_partkey": 1, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    insert_row(&db, "part17", json!({"p_partkey": 2, "p_brand": "Brand#02", "p_container": "Container_01"})).await;

    let ctx = PksSessionContext::new(&db);
    // 单值输出：期望 30.0（part1 的 10+20；part2 的 100 被阈值 20 排除）
    let batches = ctx
        .sql("SELECT SUM(l_extendedprice) / 7.0 AS avg_yearly FROM li17 JOIN part17 ON l_partkey = p_partkey \
              WHERE l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM li17 WHERE l_partkey = p_partkey)")
        .await
        .expect("q17 sql");
    assert_eq!(batches.iter().map(|b| b.num_rows()).sum::<usize>(), 1);
    let col = batches[0].columns()[0].as_any();
    let got = col
        .downcast_ref::<datafusion::arrow::array::Float64Array>()
        .map(|a| a.value(0))
        .or_else(|| {
            col.downcast_ref::<datafusion::arrow::array::Decimal128Array>()
                .map(|a| a.value(0) as f64)
        })
        .expect("数值列");
    // 仅 part1 的 qty=1 行入选 → SUM=10，/7 = 1.428571（退化全表 AVG 时 = 20/7 ≈ 2.857）
    assert!(
        (got - 10.0 / 7.0).abs() < 1e-9,
        "Q17 相关子查询 per-partkey AVG：期望 10/7={:.6}，实得 {got:.6}（若≈2.857=退化全表 AVG）",
        10.0 / 7.0
    );
}

/// Q17 诊断：内层相关子查询直接 SELECT，看每行的关联值。
#[tokio::test]
async fn q17_diag_correlated_inner() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "li17d", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::I64)]);
    for (pk, qty) in [(1, 10), (1, 20), (2, 100)] {
        insert_row(&db, "li17d", json!({"l_partkey": pk, "l_quantity": qty})).await;
    }
    let ctx = PksSessionContext::new(&db);

    // 外层每行 + 关联 AVG（应得 15/15/100）
    let batches = ctx
        .sql("SELECT l_partkey, l_quantity, (SELECT AVG(l_quantity) FROM li17d WHERE l_partkey = p_dummy.l_partkey) FROM li17d p_dummy")
        .await
        .expect("inner");
    for b in &batches {
        eprintln!("⑥ 关联AVG: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }

    // 非关联版（全表 AVG=43.33）
    let batches = ctx.sql("SELECT AVG(l_quantity) FROM li17d").await.expect("global");
    for b in &batches {
        eprintln!("⑦ 全表AVG: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }
}

/// Q17 诊断二：SELECT 外层列，看哪些行被 WHERE 选中（期望 part1 两行）。
#[tokio::test]
async fn q17_diag_which_rows() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "part17w", &[("p_partkey", FieldType::I64), ("p_brand", FieldType::String), ("p_container", FieldType::String)]);
    create_table(&db, "li17w", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::I64), ("l_extendedprice", FieldType::F64)]);
    for (pk, qty) in [(1, 1), (1, 100), (2, 5)] {
        insert_row(&db, "li17w", json!({"l_partkey": pk, "l_quantity": qty, "l_extendedprice": 10.0})).await;
    }
    insert_row(&db, "part17w", json!({"p_partkey": 1, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    insert_row(&db, "part17w", json!({"p_partkey": 2, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    let ctx = PksSessionContext::new(&db);

    // ① 无 JOIN：外层直接 li17w
    let b1 = ctx
        .sql("SELECT l_partkey, l_quantity FROM li17w WHERE l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM li17w WHERE l_partkey = li17w.l_partkey)")
        .await
        .expect("no join");
    eprintln!("⑧ 无JOIN选中行: {:?}", b1.iter().flat_map(|b| b.columns().first().map(|c| format!("{c:?}"))).collect::<Vec<_>>());

    // ② 带 JOIN（Q17 完整形态去掉无关过滤）
    let b2 = ctx
        .sql("SELECT l_partkey, l_quantity FROM li17w JOIN part17w ON l_partkey = p_partkey WHERE l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM li17w WHERE l_partkey = p_partkey)")
        .await
        .expect("with join");
    eprintln!("⑨ JOIN选中行: {:?}", b2.iter().flat_map(|b| b.columns().first().map(|c| format!("{c:?}"))).collect::<Vec<_>>());
}

/// Q17 诊断三：WHERE 相关子查询内层 AVG 到底算了谁（把阈值打出来）。
#[tokio::test]
async fn q17_diag_threshold() {
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "li17t", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::I64)]);
    for (pk, qty) in [(1, 1), (1, 100), (2, 5)] {
        insert_row(&db, "li17t", json!({"l_partkey": pk, "l_quantity": qty})).await;
    }
    let ctx = PksSessionContext::new(&db);
    // 每行显示 0.2*AVG(per-key)：期望 [10.1, 10.1, 1.0]；退化全表 → [7.067]×3
    let b = ctx
        .sql("SELECT l_partkey, (SELECT 0.2 * AVG(l_quantity) FROM li17t WHERE l_partkey = li17t.l_partkey) AS th FROM li17t")
        .await
        .expect("th");
    for bb in &b {
        eprintln!("⑩ 每行阈值: {:?}", bb.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }
}

/// Q17 诊断四：裸 DataFusion MemTable（零 PKS 代码）跑同一条 SQL。
/// 若裸地板也输出全表 AVG → 是 DataFusion 54 对"子查询引用外层同名列"的解析行为，
/// 两边一致地"错"→ TPC-H Q17 SQL 需要别名消歧（官方 Q17 就是 t.year 限定外层）。
#[tokio::test]
async fn q17_diag_bare_datafusion() {
    use datafusion::arrow::array::{Float64Array, Int64Array};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use datafusion::prelude::SessionContext;
    use std::sync::Arc;

    let ctx = SessionContext::new();
    let schema = Arc::new(Schema::new(vec![
        Field::new("l_partkey", DataType::Int64, false),
        Field::new("l_quantity", DataType::Int64, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from(vec![1, 1, 2])),
            Arc::new(Int64Array::from(vec![1, 100, 5])),
        ],
    )
    .unwrap();
    let mem = MemTable::try_new(schema, vec![vec![batch]]).unwrap();
    ctx.register_table("li17t", Arc::new(mem)).unwrap();

    let df = ctx
        .sql("SELECT l_partkey, (SELECT 0.2 * AVG(l_quantity) FROM li17t WHERE l_partkey = li17t.l_partkey) AS th FROM li17t")
        .await
        .expect("bare sql");
    let batches = df.collect().await.unwrap();
    for b in &batches {
        let pk = b.columns()[0].as_any().downcast_ref::<Int64Array>().unwrap();
        let th = b.columns()[1].as_any().downcast_ref::<Float64Array>().unwrap();
        for i in 0..b.num_rows() {
            eprintln!("⑪ 裸DF partkey={} th={}", pk.value(i), th.value(i));
        }
    }
}

/// Q17 诊断五：真实形态（JOIN + 相关子查询，子查询条件引用 JOIN 键）。
/// PKS 与裸 DF 各跑一遍，比对选中行。正确：仅 part1 qty=1 入选。
#[tokio::test]
async fn q17_diag_join_form_both_paths() {
    use datafusion::arrow::array::{Float64Array, Int64Array, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use datafusion::prelude::SessionContext;
    use std::sync::Arc;

    let sql = "SELECT l_partkey, l_quantity FROM li17j JOIN part17j ON l_partkey = p_partkey \
               WHERE l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM li17j WHERE l_partkey = p_partkey)";

    // ── 裸 DF ──
    let bctx = SessionContext::new();
    {
        let li_schema = Arc::new(Schema::new(vec![
            Field::new("l_partkey", DataType::Int64, false),
            Field::new("l_quantity", DataType::Int64, false),
            Field::new("l_extendedprice", DataType::Float64, false),
        ]));
        let li_batch = RecordBatch::try_new(
            li_schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 1, 2])),
                Arc::new(Int64Array::from(vec![1, 100, 5])),
                Arc::new(Float64Array::from(vec![10.0, 10.0, 10.0])),
            ],
        )
        .unwrap();
        bctx.register_table("li17j", Arc::new(MemTable::try_new(li_schema, vec![vec![li_batch]]).unwrap()))
            .unwrap();
        let p_schema = Arc::new(Schema::new(vec![
            Field::new("p_partkey", DataType::Int64, false),
            Field::new("p_brand", DataType::Utf8, false),
            Field::new("p_container", DataType::Utf8, false),
        ]));
        let p_batch = RecordBatch::try_new(
            p_schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(StringArray::from(vec!["Brand#02", "Brand#02"])),
                Arc::new(StringArray::from(vec!["Container_01", "Container_01"])),
            ],
        )
        .unwrap();
        bctx.register_table("part17j", Arc::new(MemTable::try_new(p_schema, vec![vec![p_batch]]).unwrap()))
            .unwrap();
    }
    let bdf = bctx.sql(sql).await.expect("bare join sql");
    let bb = bdf.collect().await.unwrap();
    for b in &bb {
        eprintln!("⑫ 裸DF JOIN 选中: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }

    // ── PKS ──
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "part17j", &[("p_partkey", FieldType::I64), ("p_brand", FieldType::String), ("p_container", FieldType::String)]);
    create_table(&db, "li17j", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::I64), ("l_extendedprice", FieldType::F64)]);
    for (pk, qty) in [(1, 1), (1, 100), (2, 5)] {
        insert_row(&db, "li17j", json!({"l_partkey": pk, "l_quantity": qty, "l_extendedprice": 10.0})).await;
    }
    insert_row(&db, "part17j", json!({"p_partkey": 1, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    insert_row(&db, "part17j", json!({"p_partkey": 2, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    let pctx = PksSessionContext::new(&db);
    let pb = pctx.sql(sql).await.expect("pks join sql");
    for b in &pb {
        eprintln!("⑬ PKS JOIN 选中: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }
}

/// Q17 诊断六：bench 确切 SQL 形态（JOIN + 内外同表 lineitem 无别名 + p_brand/p_container 过滤）。
/// 双路比对 SUM 值：裸 DF per-key 正确 → SUM=10；PKS 若退化 → SUM=20。
#[tokio::test]
async fn q17_diag_exact_bench_form() {
    use datafusion::arrow::array::{Float64Array, Int64Array, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use datafusion::prelude::SessionContext;
    use std::sync::Arc;

    let sql = "SELECT SUM(l_extendedprice) / 7.0 AS avg_yearly FROM li17e \
               JOIN part17e ON l_partkey = p_partkey \
               WHERE p_brand = 'Brand#02' AND p_container = 'Container_01' \
               AND l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM li17e WHERE l_partkey = p_partkey)";

    // ── 裸 DF ──
    let bctx = SessionContext::new();
    {
        let li_schema = Arc::new(Schema::new(vec![
            Field::new("l_partkey", DataType::Int64, false),
            Field::new("l_quantity", DataType::Int64, false),
            Field::new("l_extendedprice", DataType::Float64, false),
        ]));
        let li_batch = RecordBatch::try_new(
            li_schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 1, 2])),
                Arc::new(Int64Array::from(vec![1, 100, 5])),
                Arc::new(Float64Array::from(vec![10.0, 10.0, 10.0])),
            ],
        )
        .unwrap();
        bctx.register_table("li17e", Arc::new(MemTable::try_new(li_schema, vec![vec![li_batch]]).unwrap())).unwrap();
        let p_schema = Arc::new(Schema::new(vec![
            Field::new("p_partkey", DataType::Int64, false),
            Field::new("p_brand", DataType::Utf8, false),
            Field::new("p_container", DataType::Utf8, false),
        ]));
        let p_batch = RecordBatch::try_new(
            p_schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(StringArray::from(vec!["Brand#02", "Brand#02"])),
                Arc::new(StringArray::from(vec!["Container_01", "Container_01"])),
            ],
        )
        .unwrap();
        bctx.register_table("part17e", Arc::new(MemTable::try_new(p_schema, vec![vec![p_batch]]).unwrap())).unwrap();
    }
    let bdf = bctx.sql(sql).await.expect("bare");
    for b in &bdf.collect().await.unwrap() {
        eprintln!("⑭ 裸DF SUM/7: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }

    // ── PKS ──
    let db = PksDb::open_memory().expect("open");
    create_table(&db, "part17e", &[("p_partkey", FieldType::I64), ("p_brand", FieldType::String), ("p_container", FieldType::String)]);
    create_table(&db, "li17e", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::I64), ("l_extendedprice", FieldType::F64)]);
    for (pk, qty) in [(1, 1), (1, 100), (2, 5)] {
        insert_row(&db, "li17e", json!({"l_partkey": pk, "l_quantity": qty, "l_extendedprice": 10.0})).await;
    }
    insert_row(&db, "part17e", json!({"p_partkey": 1, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    insert_row(&db, "part17e", json!({"p_partkey": 2, "p_brand": "Brand#02", "p_container": "Container_01"})).await;
    let pctx = PksSessionContext::new(&db);
    for b in &pctx.sql(sql).await.expect("pks") {
        eprintln!("⑮ PKS SUM/7: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }
}

/// Q17 诊断七：9000 行（跨 8192 旋转阈值）Decimal 完整性——写前热区读 vs 强制旋转后读。
/// 若旋转丢值/清零，旋转后 SUM 会变。
#[tokio::test]
async fn q17_diag_rotate_decimal_integrity() {
    use pks_db::engine::PksDbBuilder;
    use serde_json::Value;
    let db = PksDbBuilder::memory().with_engine("pax").build().expect("pax db");
    create_table(&db, "li_rot", &[("l_partkey", FieldType::I64), ("l_quantity", FieldType::Decimal { precision: 15, scale: 2 }), ("l_extendedprice", FieldType::Decimal { precision: 15, scale: 2 })]);

    // 9000 行，partkey 循环 1..=100，quantity/price 固定可手算：qty="2.00"×9000, price="3.00"×9000
    pks_db::auth::scope_principal(
        Some(pks_db::auth::Principal::super_admin("rot")),
        async {
            for chunk_no in 0..9 {
                let rows: Vec<Value> = (0..1000)
                    .map(|i| {
                        let n = chunk_no * 1000 + i;
                        json!({"l_partkey": (n % 100) as i64 + 1, "l_quantity": "2.00", "l_extendedprice": "3.00"})
                    })
                    .collect();
                let resp = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "li_rot".into(),
                    data: json!(rows),
                    ..Default::default()
                }).expect("insert");
                assert_eq!(resp.status, "success");
            }
        },
    ).await;

    let ctx = PksSessionContext::new(&db);
    let sum_before = ctx.sql("SELECT SUM(l_quantity), SUM(l_extendedprice) FROM li_rot").await.expect("sum before");
    for b in &sum_before {
        eprintln!("⑯ 旋转前: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }

    // 强制旋转热区 → pax 列存
    let rotated = db
        .storage()
        .as_any()
        .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
        .expect("pax backend")
        .rotate_hot_to_cold_force("li_rot")
        .expect("rotate");
    eprintln!("⑰ 旋转行数: {rotated}");

    let sum_after = ctx.sql("SELECT SUM(l_quantity), SUM(l_extendedprice) FROM li_rot").await.expect("sum after");
    for b in &sum_after {
        eprintln!("⑱ 旋转后: {:?}", b.columns().iter().map(|c| format!("{c:?}")).collect::<Vec<_>>());
    }
}

/// Q17 诊断八（根因复现）：≥5000 行 pax 表多列 $eq——gpu_scan_filtered 阈值路径。
///
/// P2 探针（600K 数据集）实测：`WHERE p_brand=.. AND p_container=..` 计数 = brand 单条件计数
/// （第二 $eq 被整列丢弃），地板 392 vs PKS 2006。小数据集全过——part 表在 SF=1.0 才到
/// 2 万行 ≥ 5000（gpu_scan_filtered 激活阈值），小数据集 part 仅 200 行走纯 pax 路径。
///
/// 数据（i∈[0,6000)）：brand=Brand#02 当 i%3==0（2000 行）；cont=Container_01 当 i%5==0
/// （1200 行）；双条件 i%15==0（400 行）。旋转到 pax 块后三向计数。
#[tokio::test]
async fn q17_diag_multi_eq_over_gpu_threshold() {
    use pks_db::engine::PksDbBuilder;
    use serde_json::Value;
    let db = PksDbBuilder::memory().with_engine("pax").build().expect("pax db");
    create_table(&db, "part_r", &[("p_brand", FieldType::String), ("p_container", FieldType::String)]);

    pks_db::auth::scope_principal(
        Some(pks_db::auth::Principal::super_admin("gpu-th")),
        async {
            for chunk_no in 0..6 {
                let rows: Vec<Value> = (0..1000)
                    .map(|i| {
                        let n = chunk_no * 1000 + i;
                        json!({
                            "p_brand": if n % 3 == 0 { "Brand#02" } else { "Brand#xx" },
                            "p_container": if n % 5 == 0 { "Container_01" } else { "Container_xx" },
                        })
                    })
                    .collect();
                let resp = db
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "part_r".into(),
                        data: json!(rows),
                        ..Default::default()
                    })
                    .expect("insert");
                assert_eq!(resp.status, "success");
            }
        },
    )
    .await;

    let ctx = PksSessionContext::new(&db);
    let hot_both = run(
        &ctx,
        "SELECT * FROM part_r WHERE p_brand = 'Brand#02' AND p_container = 'Container_01'",
    )
    .await;
    eprintln!("⑲ 热区双条件行数: {hot_both}");

    let rotated = db
        .storage()
        .as_any()
        .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
        .expect("pax backend")
        .rotate_hot_to_cold_force("part_r")
        .expect("rotate");
    eprintln!("⑳ 强制旋转行数: {rotated}");

    let n_brand = run(&ctx, "SELECT * FROM part_r WHERE p_brand = 'Brand#02'").await;
    let n_cont = run(&ctx, "SELECT * FROM part_r WHERE p_container = 'Container_01'").await;
    let n_both = run(
        &ctx,
        "SELECT * FROM part_r WHERE p_brand = 'Brand#02' AND p_container = 'Container_01'",
    )
    .await;
    eprintln!("㉑ 旋转后: brand={n_brand} cont={n_cont} both={n_both}");
    assert_eq!(n_brand, 2000, "brand 单条件应 2000");
    assert_eq!(n_cont, 1200, "container 单条件应 1200");
    assert_eq!(n_both, 400, "双条件应 400（i%15==0），实得 {n_both}——多列 $eq 在 ≥5000 行 pax 路径被丢弃");
}

/// Q17 诊断九（同构 bench 形态）：part 表照抄 tpch_bench——9 列（I64 主键 + 6 String
/// + I64 + Decimal + nullable String）、Lcg 种子 300 逐位同构、20_000 行、批 1000。
/// 对照 bench P 探针：brand-only 计数（期望 2006）与 brand+container 双条件计数
/// （地板 392）。双条件若等于 brand-only → 复现"第二 $eq 丢弃"。
#[tokio::test]
async fn q17_diag_multi_eq_bench_form_9col() {
    use pks_db::engine::PksDbBuilder;
    use serde_json::Value;

    struct Lcg(u64);
    impl Lcg {
        fn range(&mut self, m: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % m
        }
        fn decimal_str(&mut self) -> String {
            let int_part = 1000 + self.range(99000);
            let frac_part = self.range(100);
            format!("{}.{frac_part:02}", int_part)
        }
    }

    let db = PksDbBuilder::memory().with_engine("pax").build().expect("pax db");
    create_table(
        &db,
        "part",
        &[
            ("p_name", FieldType::String),
            ("p_mfgr", FieldType::String),
            ("p_brand", FieldType::String),
            ("p_type", FieldType::String),
            ("p_size", FieldType::I64),
            ("p_container", FieldType::String),
            ("p_retailprice", FieldType::Decimal { precision: 15, scale: 2 }),
            ("p_comment", FieldType::String),
        ],
    );

    // create_table 的代理主键是自增，而 bench 的 p_partkey=行号显式给值——
    // 这里通过 JSON 显式提供 p_partkey 保持行键同构。代理主键 id 仍在但无碍。
    pks_db::auth::scope_principal(
        Some(pks_db::auth::Principal::super_admin("bench9")),
        async {
            let mut rng = Lcg(300);
            let mut rows: Vec<Value> = Vec::with_capacity(20_000);
            for i in 0..20_000i64 {
                rows.push(json!({
                    "p_partkey": i,
                    "p_name": format!("Part_{i}_{:05}", rng.range(99999)),
                    "p_mfgr": format!("Manufacturer#{:05}", rng.range(5)),
                    "p_brand": format!("Brand#{:02}", rng.range(10)),
                    "p_type": format!("Type_{i}"),
                    "p_size": 1 + rng.range(50) as i64,
                    "p_container": format!("Container_{:02}", rng.range(5)),
                    "p_retailprice": rng.decimal_str(),
                    "p_comment": format!("part comment {i}"),
                }));
            }
            for chunk in rows.chunks(1000) {
                let resp = db
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "part".into(),
                        data: json!(chunk),
                        ..Default::default()
                    })
                    .expect("insert");
                assert_eq!(resp.status, "success");
            }
        },
    )
    .await;

    let ctx = PksSessionContext::new(&db);
    let n_all = run(&ctx, "SELECT * FROM part").await;
    let n_count = run(&ctx, "SELECT COUNT(*) FROM part").await;
    let n_brand = run(&ctx, "SELECT * FROM part WHERE p_brand = 'Brand#02'").await;
    let n_both = run(
        &ctx,
        "SELECT * FROM part WHERE p_brand = 'Brand#02' AND p_container = 'Container_01'",
    )
    .await;
    eprintln!("㉒ bench形态: all={n_all} count={n_count} brand={n_brand} brand+cont={n_both} (期望 all=20000)");
    // 层面探针全部跑完后统一断言（中途 panic 会截断诊断输出）

    // ── 层面定位：绕过 DataFusion 直接调存储层 scan_filtered ──
    let storage = db.storage();
    let mut both: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::new();
    both.insert("p_brand".into(), json!("Brand#02"));
    both.insert("p_container".into(), json!("Container_01"));
    let direct = storage.scan_filtered("part", &both).expect("direct scan_filtered");
    eprintln!("㉓ 直调 scan_filtered 双条件: {} 行", direct.len());

    let rotated = storage
        .as_any()
        .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
        .expect("pax backend")
        .rotate_hot_to_cold_force("part")
        .expect("rotate");
    eprintln!("㉔ 强制旋转: {rotated} 行入 pax");
    let direct2 = storage.scan_filtered("part", &both).expect("scan2");
    eprintln!("㉕ 旋转后直调双条件: {} 行", direct2.len());

    // 统一断言（值级，不依赖 Lcg 计数的绝对期望）：
    // 1. SQL 路径双条件 ≠ brand-only（第二 $eq 生效）
    // 2. 直调返回的每一行 p_brand/p_container 必须精确等于目标值
    assert_ne!(
        n_both, n_brand,
        "SQL 路径双条件不能等于 brand-only——第二 $eq 被丢弃"
    );
    for (label, rows) in [("直调", direct), ("旋转后直调", direct2)] {
        for row in &rows {
            let brand_ok = row
                .get("p_brand")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s == "Brand#02");
            let cont_ok = row
                .get("p_container")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s == "Container_01");
            assert!(
                brand_ok && cont_ok,
                "{label} 返回了不满足双条件的行: brand={brand_ok} cont={cont_ok} row={row:?}"
            );
        }
        assert!(!rows.is_empty(), "{label} 不应为空（双条件有匹配行）");
    }
}
