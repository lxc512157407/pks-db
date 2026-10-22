// 探针：R11 窗口帧等价 + A3 方言白名单扩面（CAST/CONCAT/日期字面量）——plan66 S7。
// 用途：入库前探测（plan §二 A3 "探测先行" 纪律），判断哪些形态可进语料；
//       不作为常驻回归（常驻 = corpus/pks-native/variant/pairs_v5/v6.slt）。
// 运行：cargo test --test probe_r11_dialect --features sql-full -- --nocapture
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

fn setup() -> PksDb {
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    use pks_db::protocol::{DsqpOperation, DsqpRequest};
    use serde_json::json;

    let db = PksDb::open_memory().expect("open_memory");
    let entity = |t: &str| EntityDef {
        table_name: t.into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "grp".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "val".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    db.create_table(entity("r11_t")).expect("create r11_t");
    let rows = [
        (1i64, "a", 10i64), (2, "a", 20), (3, "a", 30), (4, "b", 40), (5, "b", 50),
    ];
    for (id, grp, val) in rows {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "r11_t".into(),
            data: json!({"id": id, "grp": grp, "val": val}),
            ..Default::default()
        };
        pks_db::auth::principal_context::scope_with_auth_sync(
            Some(pks_db::auth::Principal::super_admin("probe")),
            None,
            || db.execute(&req),
        )
        .expect("insert r11_t");
    }
    let entity2 = EntityDef {
        table_name: "dl_t".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "val".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    db.create_table(entity2).expect("create dl_t");
    for (id, name, val) in [(1i64, Some("alpha"), Some(10i64)), (2, Some("beta"), Some(20)), (3, Some("gamma"), Some(30)), (4, None, None)] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "dl_t".into(),
            data: json!({"id": id, "name": name, "val": val}),
            ..Default::default()
        };
        pks_db::auth::principal_context::scope_with_auth_sync(
            Some(pks_db::auth::Principal::super_admin("probe")),
            None,
            || db.execute(&req),
        )
        .expect("insert dl_t");
    }
    db
}

fn show(label: &str, r: Result<Vec<Value>, String>) {
    match r {
        Ok(rows) => println!("[probe] {label}: OK {rows:?}"),
        Err(e) => println!("[probe] {label}: ERR {e}"),
    }
}

#[test]
fn probe_r11_window_frame() {
    let db = setup();
    // R11a: 窗口函数 + ROWS 帧累计 vs 手工子查询累计
    show(
        "R11a sum-rows-frame",
        sql(&db, "SELECT id, SUM(val) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM r11_t"),
    );
    show(
        "R11a manual-subquery",
        sql(&db, "SELECT id, (SELECT SUM(t2.val) FROM r11_t t2 WHERE t2.id BETWEEN r11_t.id - 1 AND r11_t.id) FROM r11_t"),
    );
    // R11b: 默认帧（RANGE UNBOUNDED PRECEDING..CURRENT ROW）= 分组累计
    show(
        "R11b partition-sum",
        sql(&db, "SELECT id, SUM(val) OVER (PARTITION BY grp ORDER BY id) FROM r11_t"),
    );
    show(
        "R11b manual-correlated",
        sql(&db, "SELECT r11_t.id, (SELECT SUM(t2.val) FROM r11_t t2 WHERE t2.grp = r11_t.grp AND t2.id <= r11_t.id) FROM r11_t"),
    );
    // R11c: row_number 排序不变量
    show(
        "R11c row_number",
        sql(&db, "SELECT id, ROW_NUMBER() OVER (ORDER BY id) FROM r11_t"),
    );
    // R11d: lag/lead
    show(
        "R11d lag",
        sql(&db, "SELECT id, LAG(val, 1) OVER (ORDER BY id) FROM r11_t"),
    );
    show(
        "R11d manual-lag",
        sql(&db, "SELECT a.id, (SELECT b.val FROM r11_t b WHERE b.id = a.id - 1) FROM r11_t a"),
    );
}

#[test]
fn probe_a3_cast() {
    let db = setup();
    show("A3 cast-i64-to-text", sql(&db, "SELECT CAST(id AS VARCHAR) FROM dl_t WHERE id = 1"));
    show("A3 cast-pg-style", sql(&db, "SELECT id::TEXT FROM dl_t WHERE id = 1"));
    show("A3 cast-text-to-i64", sql(&db, "SELECT CAST('42' AS BIGINT)"));
    show("A3 mysql-style-cast", sql(&db, "SELECT CAST(val AS CHAR) FROM dl_t WHERE id = 1"));
}

#[test]
fn probe_a3_concat() {
    let db = setup();
    show("A3 concat-fn-2", sql(&db, "SELECT CONCAT('a', 'b')"));
    show("A3 concat-fn-3", sql(&db, "SELECT CONCAT(name, '-', 'x') FROM dl_t WHERE id = 1"));
    show("A3 concat-pg-op", sql(&db, "SELECT 'a' || 'b'"));
    show("A3 concat-null", sql(&db, "SELECT CONCAT(name, 'z') FROM dl_t WHERE id = 4"));
}

#[test]
fn probe_a3_date_literal() {
    let db = setup();
    show("A3 date-keyword", sql(&db, "SELECT DATE '2024-02-29'"));
    show("A3 date-cast-str", sql(&db, "SELECT CAST('2024-02-29' AS DATE)"));
    show("A3 extract-cast", sql(&db, "SELECT EXTRACT(YEAR FROM DATE '2024-02-29')"));
    show("A3 extract-cast2", sql(&db, "SELECT EXTRACT(YEAR FROM CAST('2024-02-29' AS DATE))"));
}
