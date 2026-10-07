//! 窗口帧 EXCLUDE 差分改写 e2e（pg-olap-gap-map §仍缺-1，2026-10-03）。
//!
//! 走 PksSessionContext::sql 全链路（session.sql 文本管道挂点）：真实建表灌数，
//! EXCLUDE CURRENT ROW/TIES/GROUP 三种可改写形态核对数值（含 NULL 自身、
//! peer 组、EXCLUDE GROUP 排空帧的 SUM=NULL 语义）；ROWS 帧诚实拒绝
//! （DF 原样报错）。期望值手工按 SQL 标准帧语义推演（数据见各测试注释）。

#![cfg(all(test, feature = "sql-compat"))]

use crate::context::PksSessionContext;
use crate::engine::PksDbBuilder;
use crate::entity::{EntityDef, FieldDef, FieldType};
use datafusion::arrow::array::{Array, Float64Array, Int64Array};
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;

/// (g, d, v)——d 有重复（构成 peer 组）、v 含 NULL。
fn fx_entity() -> EntityDef {
    EntityDef {
        table_name: "fx".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "d".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 数据：id 1..5 → (d, v) = (10,100),(10,200),(20,300),(20,NULL),(30,500)
async fn setup() -> PksSessionContext {
    let db = PksDbBuilder::memory().build().expect("memory db build");
    db.create_table(fx_entity()).expect("create fx");
    let ctx = PksSessionContext::new(&db);
    ctx.sql("INSERT INTO fx (id, d, v) VALUES (1, 10, 100), (2, 10, 200), (3, 20, 300), (4, 20, NULL), (5, 30, 500)")
        .await
        .expect("insert fx rows");
    ctx
}

/// 按 id 收集 (id, col) 两列映射（col 名由调用方指定）。
async fn collect_id_map(ctx: &PksSessionContext, sql: &str, col: &str) -> HashMap<i64, Option<i64>> {
    let batches = ctx.sql(sql).await.expect("query ok");
    batch_to_id_map(&batches, col)
}

fn batch_to_id_map(batches: &[RecordBatch], col: &str) -> HashMap<i64, Option<i64>> {
    let mut out = HashMap::new();
    for b in batches {
        let ids = b
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .expect("id 列 Int64");
        let idx = b
            .schema()
            .index_of(col)
            .unwrap_or_else(|_| panic!("列 {col} 不在结果中"));
        let vals = b
            .column(idx)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap_or_else(|| panic!("列 {col} 应为 Int64"));
        for i in 0..b.num_rows() {
            out.insert(ids.value(i), if vals.is_null(i) { None } else { Some(vals.value(i)) });
        }
    }
    out
}

/// EXCLUDE CURRENT ROW（缺省帧）：
/// 缺省帧 running sum（peer 全含）= [300,300,600,600,1100]，减自身 v：
/// [200,100,300,600(id4 自身 NULL 不减),600]。
#[tokio::test]
async fn exclude_current_row_end_to_end() {
    let ctx = setup().await;
    let got = collect_id_map(
        &ctx,
        "SELECT id, sum(v) OVER (ORDER BY d EXCLUDE CURRENT ROW) AS s FROM fx ORDER BY id",
        "s",
    )
    .await;
    let mut expected = HashMap::new();
    for (id, v) in [(1, 200), (2, 100), (3, 300), (4, 600), (5, 600)] {
        expected.insert(id, Some(v));
    }
    assert_eq!(got, expected, "EXCLUDE CURRENT ROW 差分值不符");
}

/// EXCLUDE GROUP（缺省帧）：减整 peer 组。d=10 组排空 → SUM(NULL 语义)；
/// 其余 = [_,_,300,300,600]。
#[tokio::test]
async fn exclude_group_end_to_end() {
    let ctx = setup().await;
    let got = collect_id_map(
        &ctx,
        "SELECT id, sum(v) OVER (ORDER BY d EXCLUDE GROUP) AS s FROM fx ORDER BY id",
        "s",
    )
    .await;
    let mut expected = HashMap::new();
    expected.insert(1, None); // 排空帧 → SUM=NULL（CASE 守卫，不得是 0）
    expected.insert(2, None);
    expected.insert(3, Some(300));
    expected.insert(4, Some(300));
    expected.insert(5, Some(600));
    assert_eq!(got, expected, "EXCLUDE GROUP 差分值不符");
}

/// EXCLUDE TIES（缺省帧）：frame − peer + self = [100,200,600,300,1100]。
#[tokio::test]
async fn exclude_ties_end_to_end() {
    let ctx = setup().await;
    let got = collect_id_map(
        &ctx,
        "SELECT id, sum(v) OVER (ORDER BY d EXCLUDE TIES) AS s FROM fx ORDER BY id",
        "s",
    )
    .await;
    let mut expected = HashMap::new();
    for (id, v) in [(1, 100), (2, 200), (3, 600), (4, 300), (5, 1100)] {
        expected.insert(id, Some(v));
    }
    assert_eq!(got, expected, "EXCLUDE TIES 差分值不符");
}

/// AVG EXCLUDE CURRENT ROW：与 DF 自身 AVG 同为 Float64 语义（(S−v)/(n−cnt1)）。
/// id4 自身 v=NULL：排除后剩 (100,200,300) → 200.0。
#[tokio::test]
async fn avg_exclude_current_row_end_to_end() {
    let ctx = setup().await;
    let batches = ctx
        .sql("SELECT id, avg(v) OVER (ORDER BY d EXCLUDE CURRENT ROW) AS a FROM fx ORDER BY id")
        .await
        .expect("avg query ok");
    let mut got = Vec::new();
    for b in &batches {
        let ids = b
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .expect("id Int64");
        let idx = b.schema().index_of("a").expect("列 a");
        let vals = b
            .column(idx)
            .as_any()
            .downcast_ref::<Float64Array>()
            .expect("avg 列 Float64");
        for i in 0..b.num_rows() {
            got.push((ids.value(i), vals.value(i)));
        }
    }
    assert_eq!(
        got,
        vec![(1, 200.0), (2, 100.0), (3, 150.0), (4, 200.0), (5, 200.0)],
        "AVG 差分值不符"
    );
}

/// ROWS 帧 + GROUP：peer 边界依赖物理行序，文本层不可表达 → 诚实拒绝
/// （原样透传，DF 报真实解析错误；改写层零扰动）。
#[tokio::test]
async fn rows_frame_group_honest_reject() {
    let ctx = setup().await;
    let err = ctx
        .sql("SELECT id, sum(v) OVER (ORDER BY d ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE GROUP) AS s FROM fx")
        .await
        .expect_err("ROWS 帧 EXCLUDE 必须被拒");
    let msg = err.to_string();
    assert!(
        msg.contains("EXCLUDE"),
        "错误应指向 EXCLUDE 解析失败（零扰动证据）: {msg}"
    );
}
