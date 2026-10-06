//! 二级索引有序范围面（Phase 1）router 集成测试。
//!
//! 端到端验证 SQL 层形态：`WHERE 前缀列 = 常量 AND 范围列 [NOT] BETWEEN/>=/<`
//! 经 translator 直译为 DSQP 过滤（`{"$gte":..,"$lte":..}` 等），executor 的
//! `SqlIndexStore::probe_range` 据此走 BTreeMap 范围切分（小表路由 Dsqp 路径）。
//! 契约：
//! - 结果与全表扫描语义一致（复滤兜底保证精确）；
//! - 写后失效 + 惰性重建后结果仍正确；
//! - 不满足范围形态（prefix-only）不触发本路径（既有哈希面/全扫行为不变）。

#![cfg(test)]
use super::*;
use crate::auth::rbac::{Permission, Privilege, Resource, Role};
use crate::auth::{Principal, PrincipalKind, scope_principal};
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

/// 读取 storage 当前逻辑 schema 下的所有行（跳过 _pks_ 系统列）。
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
                    .and_then(crate::pks_provider::compact_value_to_json)
                    .unwrap_or(serde_json::Value::Null);
                m.insert(name.clone(), v);
            }
            m
        })
        .collect()
}

/// 通过 router 执行 SELECT 并返回 Dsqp 数据行（小表走 Dsqp 直译路径）。
async fn select_data(router: &PksSqlRouter, sql: &str) -> Vec<HashMap<String, serde_json::Value>> {
    match router.execute(sql).await.expect("select") {
        RouteResult::Dsqp(resp) => resp.data,
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("expected Dsqp path for small-table SELECT: {sql}")
        }
        // 显式不可达：这些断言场景均非 CALL，不会产出多结果集。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

/// 建表 (id, status, ts) 并直写 20 行：status=1 → ts 1..10，status=2 → ts 11..20。
/// 行数取 20：3 行命中 = 15%（cost gate 30% 之下）。
async fn setup_status_ts(router: &PksSqlRouter, db: &Arc<PksDb>, table: &str) {
    router
        .execute(&format!(
            "CREATE TABLE {table} (id INTEGER, status INTEGER, ts INTEGER)"
        ))
        .await
        .expect("create");
    for ts in 1..=20i64 {
        let status = if ts <= 10 { 1 } else { 2 };
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(ts));
        v.insert("status".to_string(), json!(status));
        v.insert("ts".to_string(), json!(ts));
        db.storage().insert(table, ts, v).expect("insert");
    }
}

/// 注册具备 Insert/Update/Delete/Select（Cluster 级）权限的角色，供写路径测试使用。
fn register_writer(db: &Arc<PksDb>) {
    db.role_registry().register(Role {
        name: "rng_writer".into(),
        permissions: vec![
            Permission {
                privilege: Privilege::Insert,
                resource: Resource::Cluster,
                grantable: true,
            },
            Permission {
                privilege: Privilege::Update,
                resource: Resource::Cluster,
                grantable: true,
            },
            Permission {
                privilege: Privilege::Delete,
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

fn rng_writer() -> Principal {
    Principal {
        id: "rng-writer-u".into(),
        kind: PrincipalKind::User,
        tenant_id: None,
        roles: vec!["rng_writer".into()],
        enabled: true,
    }
}

/// 多列复合索引 (status, ts) 的「前缀等值 + 末列范围」端到端：结果精确。
#[tokio::test]
async fn range_index_prefix_eq_and_between_returns_exact_rows() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_status_ts(&router, &db, "t_rng1").await;
    router
        .execute("CREATE INDEX idx_rng1 ON t_rng1(status, ts)")
        .await
        .expect("create index");

    // BETWEEN → {"$gte":2,"$lte":4}：status=1 AND ts∈[2,4] → {2,3,4}
    let rows = select_data(&router, "SELECT id FROM t_rng1 WHERE status = 1 AND ts BETWEEN 2 AND 4").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![2, 3, 4], "前缀等值+范围应返回精确行集");

    // 严格比较（> 与 <）：切分保守闭区间，复滤保证严格性 → {3,4}
    let rows = select_data(&router, "SELECT id FROM t_rng1 WHERE status = 1 AND ts > 2 AND ts < 5").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![3, 4], "开区间严格性由复滤保证");

    // 单侧界（>=）：status=2 AND ts>=18 → {18,19,20}
    let rows = select_data(&router, "SELECT id FROM t_rng1 WHERE status = 2 AND ts >= 18").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![18, 19, 20], "单侧下界范围命中");
}

/// 单列索引纯范围（无前缀）端到端。
#[tokio::test]
async fn range_index_single_column_pure_range() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_status_ts(&router, &db, "t_rng2").await;
    router
        .execute("CREATE INDEX idx_rng2_ts ON t_rng2(ts)")
        .await
        .expect("create index");

    let rows = select_data(&router, "SELECT id FROM t_rng2 WHERE ts >= 19").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![19, 20], "单列纯范围命中（空前缀）");

    // NOT BETWEEN（[NOT] 的否定语义由复滤保证，切分只取闭区间超集）
    let rows = select_data(&router, "SELECT id FROM t_rng2 WHERE ts NOT BETWEEN 2 AND 18").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 19, 20], "NOT BETWEEN 经 DSQP 逻辑组合语义正确");
}

/// 写后失效 + 惰性重建：UPDATE 改动范围列后，同查询返回新行集
/// （走 router UPDATE → dispatch 写后自动 mark_dirty，与生产路径一致）。
#[tokio::test]
async fn range_index_write_invalidation_and_rebuild() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    setup_status_ts(&router, &db, "t_rng3").await;
    router
        .execute("CREATE INDEX idx_rng3 ON t_rng3(status, ts)")
        .await
        .expect("create index");

    // 首查建缓存
    let rows = select_data(&router, "SELECT id FROM t_rng3 WHERE status = 1 AND ts BETWEEN 2 AND 4").await;
    assert_eq!(rows.len(), 3, "初始 3 行命中");

    // UPDATE 一行进入命中区间：id=5（ts=5 → ts=3），写后 dispatch 自动失效索引
    scope_principal(Some(rng_writer()), async {
        router
            .execute("UPDATE t_rng3 SET ts = 3 WHERE id = 5")
            .await
    })
    .await
    .expect("update");

    // 重建后新行集：status=1 AND ts∈[2,4] → {2,3,4,5}
    let rows = select_data(&router, "SELECT id FROM t_rng3 WHERE status = 1 AND ts BETWEEN 2 AND 4").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![2, 3, 4, 5], "写后重建应反映 UPDATE 后的行集");
    assert_eq!(rows_of(&db, "t_rng3").len(), 20, "表共 20 行不变");
}

/// executor 直连验证（公开 API）：`sql_index_probe_keys` 对范围形态命中，
/// prefix-only 形态靠哈希面命中前缀等值——既有行为不变。
#[tokio::test]
async fn range_index_probe_hits_range_not_prefix_only() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_status_ts(&router, &db, "t_rng4").await;
    router
        .execute("CREATE INDEX idx_rng4 ON t_rng4(status, ts)")
        .await
        .expect("create index");

    // 范围形态：命中 → Some(3 行)
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!(1));
    filters.insert("ts".to_string(), json!({"$gte": 2, "$lte": 4}));
    let mut ids = db
        .executor
        .sql_index_probe_keys("t_rng4", &filters)
        .expect("范围形态应命中");
    ids.sort_unstable();
    assert_eq!(ids, vec![2, 3, 4]);

    // prefix-only（键列不全）：哈希面要求全部键列都有过滤（既有语义，#48 起），
    // 复合索引 (status,ts) 对单列 status=1 不命中 → None = 回退全扫。
    // 对比：完整键列等值则命中（status+ts 都有过滤时走哈希面点查）。
    let mut f2 = HashMap::new();
    f2.insert("status".to_string(), json!(1));
    assert!(
        db.executor.sql_index_probe_keys("t_rng4", &f2).is_none(),
        "prefix-only（键列不全）不命中索引——回退全扫（既有语义）"
    );
}

/// DsqpRequest 直发 executor（同步 `PksDb::execute`，跳过 router/cost-arbiter），
/// 验证 dispatch 层范围过滤走索引后结果与全表扫描一致（含 $in 前缀组合）。
#[tokio::test]
async fn range_index_dispatch_in_prefix_consistency() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_status_ts(&router, &db, "t_rng5").await;
    router
        .execute("CREATE INDEX idx_rng5 ON t_rng5(status, ts)")
        .await
        .expect("create index");

    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
    filters.insert("status".to_string(), json!({"$in": [1, 2]}));
    filters.insert("ts".to_string(), json!({"$lte": 3}));
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t_rng5".into(),
            filters,
            ..Default::default()
        })
        .expect("dispatch select");
    let mut ids: Vec<i64> = resp.data.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 2, 3], "IN 前缀 + 范围经索引后结果精确");

    // 与全表扫描直滤对拍（正确性金标准）
    let all = rows_of(&db, "t_rng5");
    let mut expect: Vec<i64> = all
        .iter()
        .filter(|r| {
            let st = r["status"].as_i64().unwrap();
            let ts = r["ts"].as_i64().unwrap();
            (st == 1 || st == 2) && ts <= 3
        })
        .map(|r| r["id"].as_i64().unwrap())
        .collect();
    expect.sort_unstable();
    assert_eq!(ids, expect, "索引路径结果 = 全表扫描直滤结果");
}
