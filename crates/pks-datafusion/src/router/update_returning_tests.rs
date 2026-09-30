//! update_returning_tests — UPDATE ... RETURNING（审计缺口 #2 子项，2026-09-29 补齐）。
//!
//! 验证：UPDATE ... RETURNING 返回被修改行的（更新后）列值，而非报错或静默忽略。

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

#[tokio::test]
async fn update_returning_returns_post_update_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    router
        .execute("CREATE TABLE t_ur (id INTEGER, v INTEGER)")
        .await
        .expect("create table");

    // 种子数据：绕过鉴权直写 storage（与 create_view_tests 同口径）
    let storage = db.storage();
    for (id, v) in [(1i64, 10i64), (2, 20), (3, 30)] {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(v));
        storage.insert("t_ur", id, row).expect("seed");
    }

    // UPDATE ... RETURNING 在授权主体下执行：应返回被改的 2 行，v 为更新后值
    let r = scope_principal(Some(writer()), async {
        router
            .execute("UPDATE t_ur SET v = v + 100 WHERE id <= 2 RETURNING id, v")
            .await
    })
    .await
    .expect("update returning");

    let (rows, vs) = match &r {
        RouteResult::DataFusion(batches) => {
            let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            let mut vs = Vec::new();
            for b in batches {
                let idx = b.schema().index_of("v").expect("v column");
                let arr = b
                    .column(idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .expect("v is int64");
                for i in 0..arr.len() {
                    vs.push(arr.value(i));
                }
            }
            (rows, vs)
        }
        _ => panic!("UPDATE RETURNING 必须返回 DataFusion 结果集"),
    };

    assert_eq!(rows, 2, "RETURNING 应返回 2 行");
    let mut vs = vs;
    vs.sort();
    assert_eq!(vs, vec![110, 120], "RETURNING 的 v 应为更新后的值 110/120");

    // 存储侧也应确实被更新
    let after = scope_principal(Some(writer()), async {
        router.execute("SELECT v FROM t_ur WHERE id = 1").await
    })
    .await
    .expect("select");
    if let RouteResult::DataFusion(batches) = &after {
        let v = batches[0]
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0);
        assert_eq!(v, 110, "存储侧 t_ur.id=1 的 v 应已更新为 110");
    }
}

#[tokio::test]
async fn update_returning_no_match_returns_empty() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    router
        .execute("CREATE TABLE t_urn (id INTEGER, v INTEGER)")
        .await
        .expect("create table");

    let r = scope_principal(Some(writer()), async {
        router
            .execute("UPDATE t_urn SET v = 1 WHERE id = 999 RETURNING id, v")
            .await
    })
    .await
    .expect("update returning (no match)");
    if let RouteResult::DataFusion(batches) = &r {
        let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        assert_eq!(rows, 0, "无匹配行时 RETURNING 应返回 0 行");
    } else {
        panic!("UPDATE RETURNING 必须返回 DataFusion 结果集");
    }
}
