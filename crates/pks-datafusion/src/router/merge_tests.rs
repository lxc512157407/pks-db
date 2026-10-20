//! merge_tests — MERGE INTO（审计缺口 #6 补齐，2026-09-30）。
//!
//! 验证：`MERGE INTO ... USING ... ON ... WHEN [NOT] MATCHED THEN ...` 按 join 条件
//! 正确分类目标行与源行，并分别落地 UPDATE SET / DELETE / INSERT。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use crate::pks_provider::compact_value_to_json;
use std::collections::HashMap;

fn super_admin() -> Principal {
    Principal::super_admin("root")
}

/// 直读目标表的 (id, v) 映射。
fn values_of(db: &Arc<PksDb>, table: &str) -> HashMap<i64, i64> {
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

/// 目标表行数。
fn row_count(db: &Arc<PksDb>, table: &str) -> usize {
    db.storage().scan(table).expect("scan").len()
}

#[tokio::test]
async fn merge_matched_updates_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_mg (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_mg (id INTEGER, delta INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20), (3, 30)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("v".to_string(), serde_json::json!(v));
        storage.insert("t_mg", id, row).expect("seed t");
    }
    for (id, d) in [(1i64, 5i64), (2, 7)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("delta".to_string(), serde_json::json!(d));
        storage.insert("u_mg", id, row).expect("seed u");
    }

    scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_mg USING u_mg ON t_mg.id = u_mg.id \
                 WHEN MATCHED THEN UPDATE SET v = t_mg.v + u_mg.delta",
            )
            .await
    })
    .await
    .expect("merge update");

    let vals = values_of(&db, "t_mg");
    assert_eq!(vals.get(&1).copied(), Some(15), "id=1 应更新为 10+5=15");
    assert_eq!(vals.get(&2).copied(), Some(27), "id=2 应更新为 20+7=27");
    assert_eq!(vals.get(&3).copied(), Some(30), "id=3 无匹配，应保持 30");
    assert_eq!(vals.len(), 3, "目标表行数不应变化");
}

#[tokio::test]
async fn merge_not_matched_inserts_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_mi (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_mi (id INTEGER, v INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1i64));
    row.insert("v".to_string(), serde_json::json!(10i64));
    storage.insert("t_mi", 1, row).expect("seed t");
    for (id, v) in [(1i64, 99i64), (4, 40)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("v".to_string(), serde_json::json!(v));
        storage.insert("u_mi", id, row).expect("seed u");
    }

    // 仅声明 WHEN NOT MATCHED：id=1 已匹配故不动；id=4 未匹配故插入。
    scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_mi USING u_mi ON t_mi.id = u_mi.id \
                 WHEN NOT MATCHED THEN INSERT (id, v) VALUES (u_mi.id, u_mi.v)",
            )
            .await
    })
    .await
    .expect("merge insert");

    let vals = values_of(&db, "t_mi");
    assert_eq!(vals.get(&1).copied(), Some(10), "id=1 已匹配，不应被改写");
    assert_eq!(vals.get(&4).copied(), Some(40), "id=4 未匹配，应插入 v=40");
    assert_eq!(vals.len(), 2, "应新增 1 行，共 2 行");
}

#[tokio::test]
async fn merge_matched_deletes_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_md (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_md (id INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20), (3, 30)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("v".to_string(), serde_json::json!(v));
        storage.insert("t_md", id, row).expect("seed t");
    }
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(2i64));
    storage.insert("u_md", 2, row).expect("seed u");

    scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_md USING u_md ON t_md.id = u_md.id WHEN MATCHED THEN DELETE",
            )
            .await
    })
    .await
    .expect("merge delete");

    let vals = values_of(&db, "t_md");
    assert_eq!(vals.get(&2), None, "id=2 应被删除");
    assert_eq!(vals.get(&1).copied(), Some(10), "id=1 应保留");
    assert_eq!(vals.get(&3).copied(), Some(30), "id=3 应保留");
    assert_eq!(row_count(&db, "t_md"), 2);
}

#[tokio::test]
async fn merge_combined_update_and_insert() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_mc (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_mc (id INTEGER, v INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1i64));
    row.insert("v".to_string(), serde_json::json!(10i64));
    storage.insert("t_mc", 1, row).expect("seed t");
    for (id, v) in [(1i64, 111i64), (7, 70)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("v".to_string(), serde_json::json!(v));
        storage.insert("u_mc", id, row).expect("seed u");
    }

    // 同一条 MERGE 同时含 MATCHED UPDATE 与 NOT MATCHED INSERT。
    scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_mc USING u_mc ON t_mc.id = u_mc.id \
                 WHEN MATCHED THEN UPDATE SET v = u_mc.v \
                 WHEN NOT MATCHED THEN INSERT (id, v) VALUES (u_mc.id, u_mc.v)",
            )
            .await
    })
    .await
    .expect("merge combined");

    let vals = values_of(&db, "t_mc");
    assert_eq!(vals.get(&1).copied(), Some(111), "id=1 匹配 → v 更新为 111");
    assert_eq!(vals.get(&7).copied(), Some(70), "id=7 未匹配 → 插入 v=70");
    assert_eq!(vals.len(), 2);
}

#[tokio::test]
async fn merge_requires_primary_key() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_mpk (v INTEGER)")
        .await
        .expect("create t (no pk)");
    router
        .execute("CREATE TABLE u_mpk (v INTEGER)")
        .await
        .expect("create u");
    // 无主键表执行 MERGE 应被清晰拒绝（fail-closed）。
    let r = scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_mpk USING u_mpk ON t_mpk.v = u_mpk.v \
                 WHEN MATCHED THEN UPDATE SET v = u_mpk.v",
            )
            .await
    })
    .await;
    assert!(r.is_err(), "无主键表的 MERGE 必须报错");
}

// ────────────────── MERGE 写路径约束闸门（与主路径 INSERT/UPDATE/DELETE 同闸门） ──────────────────

/// MERGE INSERT 违 CHECK：整条语句拒绝，零行落盘（fail-closed）。
#[tokio::test]
async fn merge_insert_rejects_check_violation() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_mchk (id INTEGER PRIMARY KEY, v INTEGER CHECK (v > 0))")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_mchk (id INTEGER, v INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    // 源含一行合法 + 一行违例（v = -1）
    for (id, v) in [(1i64, 10i64), (2, -1)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("v".to_string(), serde_json::json!(v));
        storage.insert("u_mchk", id, row).expect("seed u");
    }

    let r = scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_mchk USING u_mchk ON t_mchk.id = u_mchk.id \
                 WHEN NOT MATCHED THEN INSERT (id, v) VALUES (u_mchk.id, u_mchk.v)",
            )
            .await
    })
    .await;
    let err = r.expect_err("MERGE INSERT 违 CHECK 必须拒绝");
    assert!(
        err.to_string().contains("CHECK"),
        "须报 CHECK 违例：{err}"
    );
    // fail-closed：合法行也不落盘（整批拒绝，与主路径 INSERT 口径一致）
    assert_eq!(row_count(&db, "t_mchk"), 0, "违例时零行落盘");
}

/// MERGE INSERT 违 FK（引用不存在的父行）：拒绝。
#[tokio::test]
async fn merge_insert_rejects_fk_violation() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE p_mfk (id INTEGER PRIMARY KEY)")
        .await
        .expect("create parent");
    router
        .execute("CREATE TABLE c_mfk (id INTEGER PRIMARY KEY, pid INTEGER REFERENCES p_mfk(id))")
        .await
        .expect("create child");
    router
        .execute("CREATE TABLE u_mfk (id INTEGER, pid INTEGER)")
        .await
        .expect("create source");
    let storage = db.storage();
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    row.insert("pid".to_string(), serde_json::json!(999));
    storage.insert("u_mfk", 1, row).expect("seed u");

    let r = scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO c_mfk USING u_mfk ON c_mfk.id = u_mfk.id \
                 WHEN NOT MATCHED THEN INSERT (id, pid) VALUES (u_mfk.id, u_mfk.pid)",
            )
            .await
    })
    .await;
    let err = r.expect_err("MERGE INSERT 违 FK 必须拒绝");
    assert!(
        err.to_string().contains("FOREIGN KEY"),
        "须报 FK 违例：{err}"
    );
    assert_eq!(row_count(&db, "c_mfk"), 0, "违例时零行落盘");
}

/// MERGE UPDATE 违 CHECK（合并后完整行判定）：拒绝且不落盘。
#[tokio::test]
async fn merge_update_rejects_check_violation() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_muchk (id INTEGER PRIMARY KEY, v INTEGER CHECK (v > 0))")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_muchk (id INTEGER, v INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    row.insert("v".to_string(), serde_json::json!(10));
    storage.insert("t_muchk", 1, row).expect("seed t");
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    row.insert("v".to_string(), serde_json::json!(-5));
    storage.insert("u_muchk", 1, row).expect("seed u");

    let r = scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_muchk USING u_muchk ON t_muchk.id = u_muchk.id \
                 WHEN MATCHED THEN UPDATE SET v = u_muchk.v",
            )
            .await
    })
    .await;
    let err = r.expect_err("MERGE UPDATE 违 CHECK 必须拒绝");
    assert!(
        err.to_string().contains("CHECK"),
        "须报 CHECK 违例：{err}"
    );
    // 原值未被破坏
    let vals = values_of(&db, "t_muchk");
    assert_eq!(vals.get(&1).copied(), Some(10), "违例时原值保持");
}

/// MERGE DELETE 父表侧 ON DELETE RESTRICT（有子行引用）：拒绝且父行不删。
#[tokio::test]
async fn merge_delete_rejects_when_referenced_by_child() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE p_mrst (id INTEGER PRIMARY KEY)")
        .await
        .expect("create parent");
    router
        .execute(
            "CREATE TABLE c_mrst (id INTEGER PRIMARY KEY, pid INTEGER REFERENCES p_mrst(id))",
        )
        .await
        .expect("create child");
    router
        .execute("CREATE TABLE u_mrst (id INTEGER)")
        .await
        .expect("create source");
    let storage = db.storage();
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    storage.insert("p_mrst", 1, row).expect("seed parent");
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(10));
    row.insert("pid".to_string(), serde_json::json!(1));
    storage.insert("c_mrst", 10, row).expect("seed child");
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    storage.insert("u_mrst", 1, row).expect("seed source");

    let r = scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO p_mrst USING u_mrst ON p_mrst.id = u_mrst.id \
                 WHEN MATCHED THEN DELETE",
            )
            .await
    })
    .await;
    let err = r.expect_err("MERGE DELETE 被 RESTRICT 引用必须拒绝");
    assert!(
        err.to_string().contains("FOREIGN KEY"),
        "须报 FK 参照违例：{err}"
    );
    assert_eq!(row_count(&db, "p_mrst"), 1, "父行未删");
    assert_eq!(row_count(&db, "c_mrst"), 1, "子行未动");
}

/// MERGE 合法路径回归：约束满足时四分支照常工作（防闸门误伤）。
#[tokio::test]
async fn merge_valid_paths_still_work_with_constraints() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_mok (id INTEGER PRIMARY KEY, v INTEGER CHECK (v > 0))")
        .await
        .expect("create t");
    router
        .execute("CREATE TABLE u_mok (id INTEGER, v INTEGER)")
        .await
        .expect("create u");
    let storage = db.storage();
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    row.insert("v".to_string(), serde_json::json!(5));
    storage.insert("t_mok", 1, row).expect("seed t");
    for (id, v) in [(1i64, 7i64), (2, 70)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(id));
        row.insert("v".to_string(), serde_json::json!(v));
        storage.insert("u_mok", id, row).expect("seed u");
    }

    scope_principal(Some(super_admin()), async {
        router
            .execute(
                "MERGE INTO t_mok USING u_mok ON t_mok.id = u_mok.id \
                 WHEN MATCHED THEN UPDATE SET v = u_mok.v \
                 WHEN NOT MATCHED THEN INSERT (id, v) VALUES (u_mok.id, u_mok.v)",
            )
            .await
    })
    .await
    .expect("合法 MERGE 应成功");

    let vals = values_of(&db, "t_mok");
    assert_eq!(vals.get(&1).copied(), Some(7), "匹配行更新");
    assert_eq!(vals.get(&2).copied(), Some(70), "未匹配行插入");
    assert_eq!(vals.len(), 2);
}
