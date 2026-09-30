//! update_order_by_tests — UPDATE ... ORDER BY ... [LIMIT n]（审计缺口 #2 子项补齐）。
//!
//! 验证：UPDATE 带 ORDER BY + LIMIT 时，仅排序后受 LIMIT 约束的子集被修改；
//! 带 RETURNING 时，仅该子集以更新后值返回。

#![cfg(test)]
use super::*;
use crate::auth::rbac::{Permission, Privilege, Resource, Role};
use crate::auth::{Principal, PrincipalKind, scope_principal};
use datafusion::arrow::array::Int64Array;
use serde_json::json;
use std::collections::HashMap;

fn register_writer(db: &Arc<PksDb>) {
    db.role_registry().register(Role {
        name: "writer".into(),
        permissions: vec![
            Permission {
                privilege: Privilege::Update,
                resource: Resource::Cluster,
                grantable: true,
            },
            Permission {
                privilege: Privilege::Select,
                resource: Resource::Cluster,
                grantable: true,
            },
        ],
        is_builtin: false,
    });
}

fn writer() -> Principal {
    Principal {
        id: "writer-u".into(),
        kind: PrincipalKind::User,
        tenant_id: None,
        roles: vec!["writer".into()],
        enabled: true,
    }
}

/// 把所有行的 (id, v) 读出来，按 id 排序返回 Vec<(id, v)>。
/// 兼容 DataFusion / DataFusionCacheHit（Arrow 批）/ Dsqp（JSON 行）三种结果形态。
async fn read_all(router: &PksSqlRouter, table: &str) -> Vec<(i64, i64)> {
    let sql = format!("SELECT id, v FROM {table} ORDER BY id");
    let r = scope_principal(Some(writer()), async { router.execute(&sql).await })
        .await
        .expect("select all");
    let mut out = Vec::new();
    match &r {
        RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => {
            for b in batches {
                let id_idx = b.schema().index_of("id").expect("id column");
                let v_idx = b.schema().index_of("v").expect("v column");
                let ids = b
                    .column(id_idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .expect("id int64");
                let vs = b
                    .column(v_idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .expect("v int64");
                for i in 0..ids.len() {
                    out.push((ids.value(i), vs.value(i)));
                }
            }
        }
        RouteResult::Dsqp(resp) => {
            for row in &resp.data {
                let id = row.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                let v = row.get("v").and_then(|v| v.as_i64()).unwrap_or(0);
                out.push((id, v));
            }
        }
        _ => panic!("SELECT 必须返回 DataFusion/Dsqp 结果集"),
    }
    out
}

#[tokio::test]
async fn update_order_by_limit_updates_only_subset() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    // 必须有主键列——引擎以主键为行身份定位 ORDER BY 子集
    router
        .execute("CREATE TABLE t_uo (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create table");

    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20), (3, 30), (4, 40), (5, 50)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(v));
        storage.insert("t_uo", id, row).expect("seed");
    }

    // ORDER BY id DESC LIMIT 2 → 仅 id=5,4 被改（最高两个 id），其余不变
    let r = scope_principal(Some(writer()), async {
        router
            .execute("UPDATE t_uo SET v = 999 ORDER BY id DESC LIMIT 2")
            .await
    })
    .await
    .expect("update order by limit");
    // 非 RETURNING：返回的是影响行数结果集，这里只校验存储侧
    let _ = r;

    let rows = read_all(&router, "t_uo").await;
    assert_eq!(
        rows,
        vec![(1, 10), (2, 20), (3, 30), (4, 999), (5, 999)],
        "ORDER BY id DESC LIMIT 2 应仅更新 id=4,5（最高两个 id）"
    );
}

#[tokio::test]
async fn update_order_by_asc_limit_returning_subset() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    router
        .execute("CREATE TABLE t_uor (id INTEGER PRIMARY KEY, v INTEGER)")
        .await
        .expect("create table");

    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20), (3, 30), (4, 40), (5, 50)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(v));
        storage.insert("t_uor", id, row).expect("seed");
    }

    // 注意：sqlparser 0.62 的 UPDATE 语法要求 RETURNING 在 ORDER BY 之前
    // （parse_update 先吃 RETURNING 再吃 ORDER BY）。故组合语句须写成
    // `... RETURNING ... ORDER BY ... LIMIT ...` 顺序，否则整句解析失败。
    // ORDER BY id ASC LIMIT 3 RETURNING → 仅 id=1,2,3 以更新后值返回
    let r = scope_principal(Some(writer()), async {
        router
            .execute("UPDATE t_uor SET v = v + 727 RETURNING id, v ORDER BY id ASC LIMIT 3")
            .await
    })
    .await
    .expect("update order by limit returning");

    let (ids, vs) = match &r {
        RouteResult::DataFusion(batches) => {
            let mut ids = Vec::new();
            let mut vs = Vec::new();
            for b in batches {
                let id_idx = b.schema().index_of("id").expect("id column");
                let v_idx = b.schema().index_of("v").expect("v column");
                let aid = b
                    .column(id_idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .expect("id int64");
                let av = b
                    .column(v_idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .expect("v int64");
                for i in 0..aid.len() {
                    ids.push(aid.value(i));
                    vs.push(av.value(i));
                }
            }
            (ids, vs)
        }
        _ => panic!("UPDATE RETURNING 必须返回 DataFusion 结果集"),
    };
    assert_eq!(ids, vec![1, 2, 3], "RETURNING 应只返回被改的 3 行（按 id 升序）");
    assert_eq!(vs, vec![737, 747, 757], "RETURNING 的 v 应为更新后的值");

    // 存储侧：仅 id=1,2,3 被改，4,5 仍为原值
    let rows = read_all(&router, "t_uor").await;
    assert_eq!(
        rows,
        vec![(1, 737), (2, 747), (3, 757), (4, 40), (5, 50)],
        "ORDER BY ... LIMIT 3 应仅更新前 3 行"
    );
}

#[tokio::test]
async fn update_order_by_no_pk_is_rejected() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    // 无主键表
    router
        .execute("CREATE TABLE t_uonp (id INTEGER, v INTEGER)")
        .await
        .expect("create table");

    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(v));
        storage.insert("t_uonp", id, row).expect("seed");
    }

    let r = scope_principal(Some(writer()), async {
        router
            .execute("UPDATE t_uonp SET v = 999 ORDER BY id LIMIT 1")
            .await
    })
    .await;
    assert!(
        r.is_err(),
        "无主键表的 ORDER BY UPDATE 应被明确拒绝（fail-closed）"
    );
}
