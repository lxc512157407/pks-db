//! BATCH-104 §一 B 面回归：DATE 列等值谓词经 DataFusion 路径必须命中。
//!
//! 机理（2026-10-21 探针实证，EXPLAIN VERBOSE + scan_filtered 双面对拍）：
//! - DF 优化器把 `f1 = '1957-04-09'` 常量折叠为 `Date32(日序数)` 字面量
//!   （EXPLAIN: `full_filters=[f1 = Date32("1957-04-09")]`）；
//! - `scalar_to_json(Date32)` 曾把日序数数值直接放进 DSQP 过滤值槽，而存储
//!   热区 date 列是 `CompactValue::SmallStr("YYYY-MM-DD")`——字符串值对数值
//!   探针走 `eq_json` 的 Str×Number 分支按 `parse::<f64>` 比较（ISO 串失败）
//!   → 恒不命中；
//! - `$eq` 已在 `supports_filters_pushdown` 声明 Exact，DF 删除 FilterExec，
//!   点查 0 行即最终结果（静默漏数据，无兜底）。
//! 修复：值槽回写 ISO 串（`arrow_conv::days_to_iso`），与存储形态一致。
#![cfg(feature = "sql-full")]

mod common;

use common::TestDbBuilder;
use datafusion::arrow::array::Date32Array;
use pks_common::value::CompactValue;
use pks_db::auth::Principal;
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::extended_types::ExtendedValue;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

fn insert_row(db: &pks_db::PksDb, table: &str, row: serde_json::Value) {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: row,
        ..Default::default()
    };
    let resp = scope_with_auth_sync(Some(Principal::super_admin("date-df-regress")), None, || {
        db.execute(&req)
    })
    .expect("insert failed");
    assert_eq!(resp.status, "success", "insert error: {:?}", resp.error);
}

async fn df_date_rows(ctx: &PksSessionContext, sql: &str) -> Vec<i32> {
    let batches = ctx.sql(sql).await.unwrap_or_else(|e| panic!("{sql} => {e}"));
    let mut out = Vec::new();
    for b in &batches {
        let a = b
            .column(0)
            .as_any()
            .downcast_ref::<Date32Array>()
            .expect("f1 should be Date32");
        out.extend(a.iter().flatten());
    }
    out
}

fn date_table() -> EntityDef {
    EntityDef {
        table_name: "dt_regress".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "f1".into(),
                field_type: FieldType::Date,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 端到端：普通查询 / CTE / 派生表 / DISTINCT 四种下发形态都必须命中
/// （后三者在差分语料 B 面强制走 DataFusion；DISTINCT 同属 DF 面）。
#[tokio::test]
async fn date_eq_df_plain_cte_derived_distinct_all_hit() {
    let handle = TestDbBuilder::new().with_table(date_table()).build();
    let db = &handle.db;
    let t = handle.tables[0].clone();
    insert_row(db, &t, json!({"id": 1, "f1": "1957-04-09"}));
    insert_row(db, &t, json!({"id": 2, "f1": "1996-02-29"}));

    let want = vec![ExtendedValue::iso_date_to_days("1957-04-09").unwrap()];
    let forms = [
        format!("SELECT f1 FROM \"{t}\" WHERE f1 = '1957-04-09'"),
        format!("WITH g AS (SELECT * FROM \"{t}\") SELECT f1 FROM g WHERE f1 = '1957-04-09'"),
        format!("SELECT f1 FROM (SELECT * FROM \"{t}\") AS sub WHERE f1 = '1957-04-09'"),
        format!("SELECT DISTINCT f1 FROM \"{t}\" WHERE f1 = '1957-04-09'"),
    ];
    let ctx = PksSessionContext::new(db);
    for sql in &forms {
        assert_eq!(df_date_rows(&ctx, sql).await, want, "SQL: {sql}");
    }

    // 负对照：不存在的日期必须 0 行（证明不是"全表放行"）
    let miss = format!("WITH g AS (SELECT * FROM \"{t}\") SELECT f1 FROM g WHERE f1 = '1999-09-09'");
    assert!(df_date_rows(&ctx, &miss).await.is_empty(), "miss query: {miss}");
}

/// 钉住下推值槽契约：存储行 date 列是 ISO 串，`scan_filtered` 只认 ISO 串；
/// 日序数数值槽返回 0 行——这正是修复前 DF 等值 0 行的直接原因。
#[test]
fn storage_scan_filtered_matches_iso_string_not_day_number() {
    let handle = TestDbBuilder::new().with_table(date_table()).build();
    let db = &handle.db;
    let t = handle.tables[0].clone();
    insert_row(db, &t, json!({"id": 1, "f1": "1957-04-09"}));

    // 存储形态：ISO 串（SmallStr）
    let rows = db.storage().scan(&t).expect("scan");
    let f1_idx = rows[0]
        .field_names
        .iter()
        .position(|n| n == "f1")
        .expect("f1 column");
    match &rows[0].values[f1_idx] {
        CompactValue::SmallStr(s) => assert_eq!(s.as_str(), "1957-04-09"),
        other => panic!("date 列存储形态应为 ISO 串，实际 {other:?}"),
    }

    // ISO 串过滤命中；日序数数值过滤不命中（修复前的下推值形态）
    let mut iso = HashMap::new();
    iso.insert("f1".to_string(), json!("1957-04-09"));
    assert_eq!(db.storage().scan_filtered(&t, &iso).expect("iso").len(), 1);

    let days = ExtendedValue::iso_date_to_days("1957-04-09").expect("days");
    let mut num = HashMap::new();
    num.insert("f1".to_string(), json!(days));
    assert_eq!(
        db.storage().scan_filtered(&t, &num).expect("num").len(),
        0,
        "day-number probe must not match ISO-string storage (must be converted back)"
    );
}
