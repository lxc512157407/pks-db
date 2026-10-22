// 探针：plan65 S22 record 族投影 rowout 链——基行缺省合并的实锚观测。
// 用途：入库前探测（L1386 `(0,2)` vs 实得 `(1,2)` 的根因定位）；
//       不作为常驻回归（常驻 = pks-sql-compat / df_jsonop 单测 + 语料对拍）。
// 运行：cargo test -p pks-db --test probe_rowout_base --features sql-full -- --nocapture
#![cfg(feature = "sql-full")]

use pks_db::datafusion::{arrow_conv::record_batches_to_rows, PksSessionContext};
use pks_db::PksDb;
use serde_json::Value;

fn sql(db: &PksDb, s: &str) -> Result<Vec<Value>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let ctx = PksSessionContext::new(db);
    rt.block_on(async { ctx.sql(s).await })
        .map(|b| record_batches_to_rows(&b))
        .map_err(|e| e.to_string())
}

#[test]
fn probe_rowout_base_default_shapes() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let db = PksDb::open_memory().expect("db");

    // 复现 sweep 环境：CREATE TYPE / CREATE DOMAIN 先行（镜像落账）。
    for ddl in [
        "create type j_unordered_pair as (x int, y int)",
        "create domain j_ordered_pair as j_unordered_pair check((value).x <= (value).y)",
        "CREATE TYPE jsrec AS (i int, ia _int4, ia1 int[], ia2 int[][], ia3 int[][][], ia1d js_int_array_1d, ia2d js_int_array_2d, t text, ta text[], c char(10), ca char(10)[], ts timestamp, js json, jsb jsonb, jsa json[], rec jpop, reca jpop[])".replace("jpop", "j_unordered_pair").as_str(),
        "CREATE DOMAIN js_int_array_1d AS int[] CHECK(array_length(VALUE, 1) = 3)",
        "CREATE DOMAIN js_int_array_2d AS int[][] CHECK(array_length(VALUE, 2) = 3)",
    ] {
        if let Err(e) = sql(&db, ddl) {
            println!("DDL FAIL [{ddl}]: {e}");
        }
    }

    // 形状 1：L1386——typed 域复合基行 + 文档缺 y。期望 (0,2)。
    println!(
        "L1386 row(1,2)::j_ordered_pair + {{\"x\":0}} => {:?}",
        sql(&db, "SELECT json_populate_record(row(1,2)::j_ordered_pair, '{\"x\": 0}')")
    );
    // 形状 2：L1358——裸 row 基行（无类型名，键序推 specs）。期望 (0,1)。
    println!(
        "L1358 row(1,2) + {{f1:0,f2:1}} => {:?}",
        sql(&db, "SELECT json_populate_record(row(1,2), '{\"f1\": 0, \"f2\": 1}')")
    );
    // 形状 3：j_ordered_pair 全键文档。期望 (0,1)。
    println!(
        "L1369 null::j_ordered_pair + {{x:0,y:1}} => {:?}",
        sql(&db, "SELECT json_populate_record(null::j_ordered_pair, '{\"x\": 0, \"y\": 1}')")
    );
    // 形状 4：域数组列（CREATE DOMAIN 后 ia1d 编型）。期望 {1,2,NULL}。
    println!(
        "ia1d domain col => {:?}",
        sql(&db, "SELECT ia1d FROM json_populate_record(NULL::jsrec, '{\"ia1d\": [1, \"2\", null]}') q")
    );
}
