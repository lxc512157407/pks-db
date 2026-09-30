//! update_from_tests — UPDATE ... FROM ...（审计缺口 #2 子项，2026-09-30 补齐）。
//!
//! 验证：UPDATE ... FROM（join update）正确按 join 条件更新目标表行，且可配合 RETURNING。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use crate::pks_provider::compact_value_to_json;
use datafusion::arrow::array::Int64Array;
use serde_json::json;
use std::collections::HashMap;

fn super_admin() -> Principal {
    Principal::super_admin("root")
}

/// 在目标表 / 源表各塞入种子行（绕过鉴权直写 storage，与 update_returning_tests 同口径）。
fn seed(db: &Arc<PksDb>) {
    let storage = db.storage();
    // t(id, v)
    for (id, v) in [(1i64, 10i64), (2, 20), (3, 30)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(v));
        storage.insert("t_uf", id, row).expect("seed t");
    }
    // u(id, delta)
    for (id, d) in [(1i64, 5i64), (2, 7)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("delta".to_string(), json!(d));
        storage.insert("u_uf", id, row).expect("seed u");
    }
}

/// 直读目标表 t_uf 的 (id, v) 映射。
fn t_values(db: &Arc<PksDb>) -> HashMap<i64, i64> {
    let mut m = HashMap::new();
    for r in db.storage().scan("t_uf").expect("scan") {
        let id = r
            .field_names
            .iter()
            .position(|f| f == "id")
            .and_then(|i| r.values.get(i))
            .and_then(compact_value_to_json)
            .and_then(|v| v.as_i64());
        let v = r
            .field_names
            .iter()
            .position(|f| f == "v")
            .and_then(|i| r.values.get(i))
            .and_then(compact_value_to_json)
            .and_then(|v| v.as_i64());
        if let (Some(id), Some(v)) = (id, v) {
            m.insert(id, v);
        }
    }
    m
}

#[tokio::test]
async fn update_from_joins_and_updates_matched_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_uf (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_uf (id INTEGER, delta INTEGER)")
        .await
        .expect("create u");
    seed(&db);

    // t.id=1 → v = 10+5 = 15；t.id=2 → v = 20+7 = 27；t.id=3 在 u 中无匹配，应保持不变。
    scope_principal(Some(super_admin()), async {
        router
            .execute("UPDATE t_uf SET v = t_uf.v + u_uf.delta FROM u_uf WHERE t_uf.id = u_uf.id")
            .await
    })
    .await
    .expect("update from");

    let vals = t_values(&db);
    assert_eq!(vals.get(&1).copied(), Some(15), "id=1 应更新为 15");
    assert_eq!(vals.get(&2).copied(), Some(27), "id=2 应更新为 27");
    assert_eq!(vals.get(&3).copied(), Some(30), "id=3 无 join 匹配，应保持 30");
    assert_eq!(vals.len(), 3, "目标表行数不应变化");
}

#[tokio::test]
async fn update_from_returning_returns_updated_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_ufr (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_ufr (id INTEGER, delta INTEGER)")
        .await
        .expect("create u");
    // 用另一组表名避免与上方 seed 冲突（复用 seed 逻辑需同名，这里直接各塞 2 行）
    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(v));
        storage.insert("t_ufr", id, row).expect("seed t");
    }
    for (id, d) in [(1i64, 5i64), (2, 7)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("delta".to_string(), json!(d));
        storage.insert("u_ufr", id, row).expect("seed u");
    }

    let r = scope_principal(Some(super_admin()), async {
        router
            .execute("UPDATE t_ufr SET v = t_ufr.v + u_ufr.delta FROM u_ufr WHERE t_ufr.id = u_ufr.id RETURNING id, v")
            .await
    })
    .await
    .expect("update from returning");

    let (rows, ids, vs) = match &r {
        RouteResult::DataFusion(batches) => {
            let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            let mut ids = Vec::new();
            let mut vs = Vec::new();
            for b in batches {
                let i_idx = b.schema().index_of("id").expect("id");
                let v_idx = b.schema().index_of("v").expect("v");
                let ia = b.column(i_idx).as_any().downcast_ref::<Int64Array>().unwrap();
                let va = b.column(v_idx).as_any().downcast_ref::<Int64Array>().unwrap();
                for i in 0..ia.len() {
                    ids.push(ia.value(i));
                    vs.push(va.value(i));
                }
            }
            (rows, ids, vs)
        }
        _ => panic!("UPDATE ... FROM RETURNING 必须返回 DataFusion 结果集"),
    };
    assert_eq!(rows, 2, "RETURNING 应返回 2 行");
    let mut pairs: Vec<(i64, i64)> = ids.into_iter().zip(vs).collect();
    pairs.sort();
    assert_eq!(pairs, vec![(1, 15), (2, 27)], "RETURNING 应为更新后 (1,15)/(2,27)");

    // 存储侧也应确实更新
    let vals = t_values_renamed(&db, "t_ufr");
    assert_eq!(vals.get(&1).copied(), Some(15));
    assert_eq!(vals.get(&2).copied(), Some(27));
}

/// 直读指定目标表的 (id, v)。
fn t_values_renamed(db: &Arc<PksDb>, table: &str) -> HashMap<i64, i64> {
    let mut m = HashMap::new();
    for r in db.storage().scan(table).expect("scan") {
        let id = r
            .field_names
            .iter()
            .position(|f| f == "id")
            .and_then(|i| r.values.get(i))
            .and_then(compact_value_to_json)
            .and_then(|v| v.as_i64());
        let v = r
            .field_names
            .iter()
            .position(|f| f == "v")
            .and_then(|i| r.values.get(i))
            .and_then(compact_value_to_json)
            .and_then(|v| v.as_i64());
        if let (Some(id), Some(v)) = (id, v) {
            m.insert(id, v);
        }
    }
    m
}

#[tokio::test]
async fn update_from_requires_primary_key() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_ufpk (v INTEGER)")
        .await
        .expect("create t (no pk)");
    router
        .execute("CREATE TABLE u_ufpk (delta INTEGER)")
        .await
        .expect("create u");
    // 无主键表执行 UPDATE ... FROM 应被清晰拒绝（fail-closed）
    let r = scope_principal(Some(super_admin()), async {
        router
            .execute("UPDATE t_ufpk SET v = u_ufpk.delta FROM u_ufpk")
            .await
    })
    .await;
    assert!(r.is_err(), "无主键表的 UPDATE ... FROM 必须报错");
}
