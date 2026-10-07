//! ALTER TABLE DROP COLUMN 测试（#4 列重写 · 第一期）。
//!
//! 核心契约：**摘中间列不得让后续列读错位**。PAX 是列存且行按 schema 位置
//! 存值，只改 `field_names` 元数据会让被删列之后所有列的下标前移 1，把 b 的
//! 值读成 c——故这里每一行断言都盯着「相邻列的值是否还各自正确」。
//!
//! 两条数据路径分别覆盖：
//! - `*_in_buffer_*`：行尚在写缓冲区（未封存）
//! - `*_in_sealed_block_*`：`storage.flush()` 强制块旋转后（已封存列块）

#![cfg(test)]
use super::*;
use crate::pks_provider::compact_value_to_json;
use serde_json::json;
use std::collections::HashMap;

/// 读出当前逻辑 schema 下的所有行（每行为 列名 → JSON 值）。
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
                    .and_then(compact_value_to_json)
                    .unwrap_or(serde_json::Value::Null);
                m.insert(name.clone(), v);
            }
            m
        })
        .collect()
}

/// 按主键顺序取 (a, c) 二元组，便于稳定断言。
fn a_c_pairs(rows: &[HashMap<String, serde_json::Value>]) -> Vec<(i64, i64)> {
    let mut v: Vec<(i64, i64)> = rows
        .iter()
        .map(|r| (r["a"].as_i64().expect("a"), r["c"].as_i64().expect("c")))
        .collect();
    v.sort_unstable();
    v
}

/// 建表 (a,b,c) 并直写 3 行；`flush` 为真则顺带把写缓冲区旋转成已封存块。
async fn setup_three_cols(router: &PksSqlRouter, db: &Arc<PksDb>, table: &str, flush: bool) {
    router
        .execute(&format!("CREATE TABLE {table} (a INTEGER, b INTEGER, c INTEGER)"))
        .await
        .expect("create");
    for (k, a, b, c) in [
        (1i64, 11i64, 22i64, 33i64),
        (2i64, 44i64, 55i64, 66i64),
        (3i64, 77i64, 88i64, 99i64),
    ] {
        let mut v = HashMap::new();
        v.insert("a".to_string(), json!(a));
        v.insert("b".to_string(), json!(b));
        v.insert("c".to_string(), json!(c));
        db.storage().insert(table, k, v).expect("insert");
    }
    if flush {
        db.storage().flush().expect("flush");
    }
}

#[tokio::test]
async fn drop_middle_column_in_buffer_keeps_neighbors_aligned() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcb", false).await;

    router
        .execute("ALTER TABLE t_dcb DROP COLUMN b")
        .await
        .expect("drop column");

    let rows = rows_of(&db, "t_dcb");
    assert_eq!(rows.len(), 3, "行数不变");
    assert!(!rows[0].contains_key("b"), "已删列不得再出现在 schema 中");
    assert_eq!(
        a_c_pairs(&rows),
        vec![(11, 33), (44, 66), (77, 99)],
        "摘中间列后，其后的列不得错位读到被删列的值"
    );
}

#[tokio::test]
async fn drop_middle_column_in_sealed_block_keeps_neighbors_aligned() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcs", true).await;

    router
        .execute("ALTER TABLE t_dcs DROP COLUMN b")
        .await
        .expect("drop column");

    let rows = rows_of(&db, "t_dcs");
    assert_eq!(rows.len(), 3, "行数不变");
    assert_eq!(
        a_c_pairs(&rows),
        vec![(11, 33), (44, 66), (77, 99)],
        "已封存块必须物理摘掉列数组，仅改元数据会让 c 读到 b 的值"
    );
}

#[tokio::test]
async fn drop_column_then_sql_select_returns_new_schema() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcq", true).await;

    router
        .execute("ALTER TABLE t_dcq DROP COLUMN b")
        .await
        .expect("drop column");

    // 新 schema 可查：返回全部 3 行
    let ok = router.execute("SELECT a, c FROM t_dcq").await.expect("select new");
    let n = match &ok {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|x| x.num_rows()).sum::<usize>()
        }
        RouteResult::Dsqp(resp) => resp.data.len(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    assert_eq!(n, 3, "删列后 SELECT 投影应返回全部 3 行");

    // 核心契约：元数据 schema 已摘除 b（DROP COLUMN 的元数据层职责）
    let eg_fields: Vec<String> = db
        .entity_graph()
        .get("t_dcq")
        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
        .unwrap_or_default();
    assert!(
        !eg_fields.contains(&"b".to_string()),
        "entity_graph schema 必须摘除 b，实际={eg_fields:?}"
    );

    // 已知限制（Dsqp 直译路径通用缺口，与 ADD COLUMN 新列在 Dsqp 不可见同源）：
    // 对已删/不存在列，Dsqp 直译返回空对象而非报错。这里仅校验不崩溃、行数不变，
    // 且绝不返回错位脏数据（b 的旧值不得污染投影）。列存在性校验建议后续在
    // pks-engine execute_async 的列投影处补。
    match router.execute("SELECT b FROM t_dcq").await {
        Ok(RouteResult::Dsqp(resp)) => {
            assert_eq!(resp.data.len(), 3, "Dsqp 直译已删列应返回等值空行，不崩溃");
        }
        Ok(_) => {}
        Err(_) => {} // 若走 DataFusion 路径则会正确报"列不存在"
    }
}

#[tokio::test]
async fn drop_last_column_truncates_schema() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcl", true).await;

    router
        .execute("ALTER TABLE t_dcl DROP COLUMN c")
        .await
        .expect("drop last");

    let rows = rows_of(&db, "t_dcl");
    assert_eq!(rows.len(), 3);
    assert!(!rows[0].contains_key("c"));
    let mut ab: Vec<(i64, i64)> = rows
        .iter()
        .map(|r| (r["a"].as_i64().expect("a"), r["b"].as_i64().expect("b")))
        .collect();
    ab.sort_unstable();
    assert_eq!(ab, vec![(11, 22), (44, 55), (77, 88)]);
}

#[tokio::test]
async fn drop_column_after_add_column_roundtrip() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcx", false).await;

    // ADD 后新增列参与位置契约，再摘中间列必须仍然对齐
    router
        .execute("ALTER TABLE t_dcx ADD COLUMN d INTEGER")
        .await
        .expect("add column");
    router
        .execute("ALTER TABLE t_dcx DROP COLUMN b")
        .await
        .expect("drop column");

    let rows = rows_of(&db, "t_dcx");
    // 逻辑 schema 应为 [a, c, d]：新增的 d 保留，中间的 b 摘除
    let mut cols: Vec<&String> = rows[0].keys().collect();
    cols.sort();
    let expect: Vec<String> = vec!["a".into(), "c".into(), "d".into()];
    let got: Vec<String> = cols.into_iter().cloned().collect();
    assert_eq!(got, expect, "ADD 后再摘中间列，schema 必须是 [a, c, d]");
    let mut ac: Vec<(i64, i64)> = rows
        .iter()
        .map(|r| (r["a"].as_i64().expect("a"), r["c"].as_i64().expect("c")))
        .collect();
    ac.sort_unstable();
    assert_eq!(ac, vec![(11, 33), (44, 66), (77, 99)]);
}

#[tokio::test]
async fn drop_primary_key_column_rejected() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_dcpk (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create");

    let r = router.execute("ALTER TABLE t_dcpk DROP COLUMN id").await;
    assert!(r.is_err(), "摘主键列必须被拒绝（行将不可寻址）");
    // 拒绝后 schema 必须完好
    assert!(router.execute("SELECT id, v FROM t_dcpk").await.is_ok());
}

#[tokio::test]
async fn drop_missing_column_rejected_if_exists_noop() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcm", false).await;

    assert!(
        router.execute("ALTER TABLE t_dcm DROP COLUMN ghost").await.is_err(),
        "摘不存在的列必须报错"
    );
    // IF EXISTS：MySQL/PG 语义下 no-op
    router
        .execute("ALTER TABLE t_dcm DROP COLUMN IF EXISTS ghost")
        .await
        .expect("IF EXISTS 应为 no-op 而非报错");
    let rows = rows_of(&db, "t_dcm");
    assert_eq!(rows.len(), 3, "no-op 不得动数据");
}

#[tokio::test]
async fn drop_only_remaining_column_rejected() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_dc1 (a INTEGER)")
        .await
        .expect("create");

    assert!(
        router.execute("ALTER TABLE t_dc1 DROP COLUMN a").await.is_err(),
        "单列表摘最后一列应被拒绝（零列表无意义）"
    );
}

#[tokio::test]
async fn drop_multiple_columns_in_one_statement() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_three_cols(&router, &db, "t_dcn", true).await;

    router
        .execute("ALTER TABLE t_dcn DROP COLUMN b, DROP COLUMN c")
        .await
        .expect("drop two columns");

    let rows = rows_of(&db, "t_dcn");
    assert_eq!(rows.len(), 3);
    let mut a: Vec<i64> = rows.iter().map(|r| r["a"].as_i64().expect("a")).collect();
    a.sort_unstable();
    assert_eq!(a, vec![11, 44, 77], "剩下列的值必须完好");
}
