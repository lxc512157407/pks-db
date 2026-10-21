//! CREATE INDEX / DROP INDEX 测试（#3 索引增强版）。
//!
//! 核心契约：
//! - 全部 8 种形态均被接受并实现：单列 / 多列 / 表达式 / UNIQUE / INCLUDE /
//!   部分索引(WHERE) / USING / WITH / CONCURRENTLY。元数据随 EntityDef 持久化（落 schema.json）。
//! - UNIQUE：建索引前扫描既有数据做重复预检；写路径（INSERT/UPDATE）强制唯一约束。
//! - 等值查询命中索引列时走索引点查，结果正确；任意写后索引失效并回退全扫，结果仍正确。

#![cfg(test)]
use super::*;
use crate::auth::rbac::{Permission, Privilege, Resource, Role};
use crate::auth::{Principal, PrincipalKind, scope_principal};
use crate::protocol::{DsqpOperation, DsqpRequest};
use datafusion::arrow::array::{Array, Int64Array};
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
async fn select_data(
    router: &PksSqlRouter,
    sql: &str,
) -> Vec<HashMap<String, serde_json::Value>> {
    match router.execute(sql).await.expect("select") {
        RouteResult::Dsqp(resp) => resp.data,
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("expected Dsqp path for small-table SELECT: {sql}")
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

/// 建表 (id, cat, val) 并直写 4 行（cat 有重复值，便于验证索引点查）。
async fn setup_cat_table(router: &PksSqlRouter, db: &Arc<PksDb>, table: &str) {
    router
        .execute(&format!(
            "CREATE TABLE {table} (id INTEGER, cat TEXT, val INTEGER)"
        ))
        .await
        .expect("create");
    let data = [
        (1i64, "a", 10i64),
        (2i64, "b", 20i64),
        (3i64, "a", 30i64), // 与 id=1 同 cat='a'
        (4i64, "c", 40i64),
    ];
    for (id, cat, val) in data {
        let mut v = HashMap::new();
        v.insert("id".to_string(), serde_json::json!(id));
        v.insert("cat".to_string(), serde_json::json!(cat));
        v.insert("val".to_string(), serde_json::json!(val));
        db.storage().insert(table, id, v).expect("insert");
    }
}

/// 建表 (id, cat, val) 并直写 3 行，cat 列值互不重复（供 UNIQUE 索引干净建表）。
async fn setup_unique_cat_table(router: &PksSqlRouter, db: &Arc<PksDb>, table: &str) {
    router
        .execute(&format!(
            "CREATE TABLE {table} (id INTEGER, cat TEXT, val INTEGER)"
        ))
        .await
        .expect("create");
    let data = [
        (1i64, "a", 10i64),
        (2i64, "b", 20i64),
        (3i64, "c", 30i64),
    ];
    for (id, cat, val) in data {
        let mut v = HashMap::new();
        v.insert("id".to_string(), serde_json::json!(id));
        v.insert("cat".to_string(), serde_json::json!(cat));
        v.insert("val".to_string(), serde_json::json!(val));
        db.storage().insert(table, id, v).expect("insert");
    }
}

/// 注册具备 Insert/Update/Delete/Select（Cluster 级）权限的角色，供写路径测试使用。
fn register_writer(db: &Arc<PksDb>) {
    db.role_registry().register(Role {
        name: "idx_writer".into(),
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

fn writer() -> Principal {
    Principal {
        id: "idx-writer-u".into(),
        kind: PrincipalKind::User,
        tenant_id: None,
        roles: vec!["idx_writer".into()],
        enabled: true,
    }
}

/// 构造一条 INSERT 请求（走 executor 直译路径，触发 UNIQUE 写路径强制）。
fn insert_req(table: &str, row: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: row,
        ..Default::default()
    }
}

/// 构造一条 UPDATE 请求（filters 为等值对象，data 为要更新的字段）。
fn update_req(table: &str, filters: serde_json::Value, data: serde_json::Value) -> DsqpRequest {
    let filters: HashMap<String, serde_json::Value> = serde_json::from_value(filters).expect("filters");
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: table.to_string(),
        filters,
        data,
        ..Default::default()
    }
}

// ───────────────────────── 基础形态 ─────────────────────────

#[tokio::test]
async fn create_index_basic_and_select_correct() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_idx_basic").await;

    router
        .execute("CREATE INDEX idx_cat ON t_idx_basic(cat)")
        .await
        .expect("create index");

    let entity = db.get_entity("t_idx_basic").expect("entity");
    assert_eq!(entity.indexes.len(), 1, "应恰好一个索引");
    let idx = entity.indexes.get("idx_cat").expect("idx_cat");
    assert_eq!(idx.plain_key_columns(), vec!["cat"]);
    assert_eq!(idx.table, "t_idx_basic");
    assert!(!idx.unique);

    let rows = select_data(&router, "SELECT id, cat, val FROM t_idx_basic WHERE cat = 'a'").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "索引点查应返回全部 cat='a' 的行");

    let rows = select_data(&router, "SELECT id FROM t_idx_basic WHERE val = 20").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"].as_i64().unwrap(), 2);
}

#[tokio::test]
async fn create_index_if_not_exists_idempotent() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_idx_ine").await;

    router
        .execute("CREATE INDEX idx_cat ON t_idx_ine(cat)")
        .await
        .expect("first create");
    router
        .execute("CREATE INDEX IF NOT EXISTS idx_cat ON t_idx_ine(cat)")
        .await
        .expect("if not exists no-op");
    let dup = router
        .execute("CREATE INDEX idx_cat ON t_idx_ine(cat)")
        .await;
    assert!(dup.is_err(), "重复索引名应报错");

    assert_eq!(db.get_entity("t_idx_ine").unwrap().indexes.len(), 1);
}

#[tokio::test]
async fn drop_index_removes_metadata_and_select_still_works() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_idx_drop").await;
    router
        .execute("CREATE INDEX idx_cat ON t_idx_drop(cat)")
        .await
        .expect("create index");
    assert_eq!(db.get_entity("t_idx_drop").unwrap().indexes.len(), 1);

    router
        .execute("DROP INDEX idx_cat")
        .await
        .expect("drop index");
    assert!(
        db.get_entity("t_idx_drop").unwrap().indexes.is_empty(),
        "DROP 后索引元数据应摘除"
    );

    let rows = select_data(&router, "SELECT id FROM t_idx_drop WHERE cat = 'a'").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "删索引后等值查询仍应返回正确行");
}

#[tokio::test]
async fn drop_index_if_exists_noop() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_idx_ie").await;

    let err = router.execute("DROP INDEX no_such_idx").await;
    assert!(err.is_err(), "缺失索引无 IF EXISTS 应报错");

    router
        .execute("DROP INDEX IF EXISTS no_such_idx")
        .await
        .expect("if exists no-op");
}

// ───────────────────────── 8 种形态全部接受 ─────────────────────────

#[tokio::test]
async fn accept_unique_index_metadata() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_unique_cat_table(&router, &db, "t_u").await;

    router
        .execute("CREATE UNIQUE INDEX idx_u ON t_u(cat)")
        .await
        .expect("CREATE UNIQUE INDEX 应被接受");
    let idx = db.get_entity("t_u").unwrap().indexes.get("idx_u").cloned().unwrap();
    assert!(idx.unique, "unique 标志应置位");
    assert_eq!(idx.plain_key_columns(), vec!["cat"]);
}

#[tokio::test]
async fn accept_expression_index_metadata() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_e").await;

    router
        .execute("CREATE INDEX idx_lower ON t_e(lower(cat))")
        .await
        .expect("表达式索引应被接受");
    let idx = db.get_entity("t_e").unwrap().indexes.get("idx_lower").cloned().unwrap();
    assert!(idx.has_expression_key(), "应识别为表达式键");
    assert!(idx.plain_key_columns().is_empty(), "表达式键不计入普通列键");
}

#[tokio::test]
async fn accept_multi_column_index_and_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_m").await;
    // 再补一行区分 (cat,val) 组合：id=5 cat='a' val=10（与 id=1 同组合），便于验证点查精确性。
    db.storage()
        .insert("t_m", 5, {
            let mut v = HashMap::new();
            v.insert("id".to_string(), json!(5));
            v.insert("cat".to_string(), json!("a"));
            v.insert("val".to_string(), json!(10));
            v
        })
        .expect("insert");

    router
        .execute("CREATE INDEX idx_m ON t_m(cat, val)")
        .await
        .expect("多列索引应被接受");
    let idx = db.get_entity("t_m").unwrap().indexes.get("idx_m").cloned().unwrap();
    assert_eq!(idx.plain_key_columns(), vec!["cat", "val"], "应记录两列键");

    // 双列等值命中索引点查：cat='a' AND val=10 → id=1 与 id=5
    let rows = select_data(&router, "SELECT id FROM t_m WHERE cat = 'a' AND val = 10").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 5], "多列索引点查应精确命中 (a,10)");

    // 仅单列过滤：索引不可用（缺 val），回退全扫，结果仍正确（cat='a' → 1,3,5）
    let rows = select_data(&router, "SELECT id FROM t_m WHERE cat = 'a'").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3, 5], "单列过滤应回退全扫返回正确行");
}

#[tokio::test]
async fn accept_concurrently_index_metadata() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_cc").await;

    router
        .execute("CREATE INDEX CONCURRENTLY idx_cc ON t_cc(cat)")
        .await
        .expect("CONCURRENTLY 应被接受");
    let idx = db.get_entity("t_cc").unwrap().indexes.get("idx_cc").cloned().unwrap();
    assert!(idx.concurrently, "concurrently 标志应置位");
}

#[tokio::test]
async fn reject_unsupported_using_method() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_gi").await;

    // C-1 路由面对齐（2026-10-21，复用 map_pg_index_method 单一实现）：
    // gist/spgist → "fulltext" 登记；brin → None（ZoneMap 自动）；
    // 未知方法仍诚实拒绝。
    let r = router
        .execute("CREATE INDEX idx_gst ON t_gi(cat) USING gist")
        .await;
    assert!(r.is_ok(), "USING gist 应按 C-1 映射放行（fulltext 登记）");
    let idx = db.get_entity("t_gi").unwrap().indexes.get("idx_gst").cloned().unwrap();
    assert_eq!(idx.using.as_deref(), Some("fulltext"));

    let r2 = router
        .execute("CREATE INDEX idx_spg ON t_gi(cat) USING spgist")
        .await;
    assert!(r2.is_ok(), "USING spgist 应按 C-1 映射放行（fulltext 登记）");

    let r3 = router
        .execute("CREATE INDEX idx_brin ON t_gi(cat) USING brin")
        .await;
    assert!(r3.is_ok(), "USING brin 应放行（ZoneMap 自动生效）");
    let idx3 = db.get_entity("t_gi").unwrap().indexes.get("idx_brin").cloned().unwrap();
    assert_eq!(idx3.using, None, "brin → None（内核自动选型）");

    let r4 = router
        .execute("CREATE INDEX idx_bogus ON t_gi(cat) USING bogus")
        .await;
    assert!(r4.is_err(), "未知方法应诚实拒绝");
}

/// C-2 语法通道：`CREATE INDEX ... USING gin (json_col)` 翻转 json_gin
/// 标记（块构建/盘载建键 posting，`@>`/`?` 据键剪枝）+ 索引登记可见。
#[tokio::test]
async fn accept_using_gin_on_json_column() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_gj (id INTEGER, doc JSON)")
        .await
        .expect("create");

    router
        .execute("CREATE INDEX idx_gj ON t_gj USING gin (doc)")
        .await
        .expect("USING gin 于 JSON 列应被接受");
    let entity = db.get_entity("t_gj").unwrap();
    let idx = entity.indexes.get("idx_gj").cloned().unwrap();
    assert_eq!(idx.using.as_deref(), Some("gin"));
    let doc = entity.fields.iter().find(|f| f.name == "doc").unwrap();
    assert!(doc.json_gin, "gin 索引键列应翻转 json_gin 标记");

    // DROP INDEX 对称面：标记回收
    router.execute("DROP INDEX idx_gj").await.expect("drop");
    let entity = db.get_entity("t_gj").unwrap();
    let doc = entity.fields.iter().find(|f| f.name == "doc").unwrap();
    assert!(!doc.json_gin, "DROP 后 json_gin 应回收（无其它 gin 索引覆盖）");
}

#[tokio::test]
async fn accept_using_btree_and_hash() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_ub").await;

    router
        .execute("CREATE INDEX idx_bt ON t_ub(cat) USING btree")
        .await
        .expect("USING btree 应被接受");
    let idx = db.get_entity("t_ub").unwrap().indexes.get("idx_bt").cloned().unwrap();
    assert_eq!(idx.using.as_deref(), Some("btree"));

    // 第二张表测 hash（需再建表，索引名/IP 全局唯一无关表）
    router
        .execute("CREATE TABLE t_uh (id INTEGER, cat TEXT)")
        .await
        .expect("create");
    router
        .execute("CREATE INDEX idx_h ON t_uh(cat) USING hash")
        .await
        .expect("USING hash 应被接受");
    let idx = db.get_entity("t_uh").unwrap().indexes.get("idx_h").cloned().unwrap();
    assert_eq!(idx.using.as_deref(), Some("hash"));
}

#[tokio::test]
async fn accept_include_columns() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_in").await;

    router
        .execute("CREATE INDEX idx_in ON t_in(cat) INCLUDE (val)")
        .await
        .expect("INCLUDE 应被接受");
    let idx = db.get_entity("t_in").unwrap().indexes.get("idx_in").cloned().unwrap();
    assert_eq!(idx.include, vec!["val".to_string()], "INCLUDE 列应被记录");
}

#[tokio::test]
async fn accept_partial_index_where() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_p").await;

    router
        .execute("CREATE INDEX idx_p ON t_p(cat) WHERE cat = 'a'")
        .await
        .expect("部分索引应被接受");
    let idx = db.get_entity("t_p").unwrap().indexes.get("idx_p").cloned().unwrap();
    assert_eq!(
        idx.predicate.as_deref(),
        Some("cat = 'a'"),
        "部分索引谓词应被记录"
    );
    // 查询仍正确（部分索引不影响结果，仅影响索引覆盖行）
    let rows = select_data(&router, "SELECT id FROM t_p WHERE cat = 'c'").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"].as_i64().unwrap(), 4);
}

#[tokio::test]
async fn accept_with_options() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_w").await;

    router
        .execute("CREATE INDEX idx_w ON t_w(cat) WITH (fillfactor = 70)")
        .await
        .expect("WITH 应被接受");
    let idx = db.get_entity("t_w").unwrap().indexes.get("idx_w").cloned().unwrap();
    assert_eq!(
        idx.with_options.get("fillfactor").map(String::as_str),
        Some("70"),
        "WITH 键值对应被记录"
    );
}

// ───────────────────────── UNIQUE：建索引预检 + 写路径强制 ─────────────────────────

#[tokio::test]
async fn unique_index_precheck_rejects_existing_duplicates() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // setup_cat_table 中 cat='a' 出现两次 → 建 UNIQUE 必须失败
    setup_cat_table(&router, &db, "t_up").await;

    let r = router
        .execute("CREATE UNIQUE INDEX idx_up ON t_up(cat)")
        .await;
    assert!(r.is_err(), "既有重复数据上建 UNIQUE 索引必须拒绝（预检）");
    // 元数据不应落库
    assert!(
        db.get_entity("t_up").unwrap().indexes.is_empty(),
        "预检失败不应创建索引元数据"
    );
}

#[tokio::test]
async fn unique_index_enforces_on_insert() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    setup_unique_cat_table(&router, &db, "t_ui").await;
    router
        .execute("CREATE UNIQUE INDEX idx_ui ON t_ui(cat)")
        .await
        .expect("clean 表上建 UNIQUE 应成功");

    // 已有 cat='a'（id=1），再插 cat='a' → 应被拒绝
    let dup = scope_principal(Some(writer()), async {
        db.execute(&insert_req("t_ui", json!({"id": 9, "cat": "a", "val": 99})))
    })
    .await;
    assert!(dup.is_err(), "INSERT 撞 UNIQUE 索引应被拒绝");

    // 新值 cat='z' → 允许
    scope_principal(Some(writer()), async {
        db.execute(&insert_req("t_ui", json!({"id": 10, "cat": "z", "val": 100})))
    })
    .await
    .expect("INSERT 唯一新值应成功");
    let rows = rows_of(&db, "t_ui");
    assert_eq!(rows.len(), 4, "唯一新值插入后应有 4 行");
}

#[tokio::test]
async fn unique_index_enforces_on_update() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    setup_unique_cat_table(&router, &db, "t_uu").await;
    router
        .execute("CREATE UNIQUE INDEX idx_uu ON t_uu(cat)")
        .await
        .expect("clean 表上建 UNIQUE 应成功");

    // UPDATE id=2(cat='b') SET cat='a' → 'a' 已存在（id=1）→ 应被拒绝
    let dup = scope_principal(Some(writer()), async {
        db.execute(&update_req("t_uu", json!({"id": 2}), json!({"cat": "a"})))
    })
    .await;
    assert!(dup.is_err(), "UPDATE 撞 UNIQUE 索引应被拒绝");

    // UPDATE id=2 SET cat='y'（新值）→ 允许
    scope_principal(Some(writer()), async {
        db.execute(&update_req("t_uu", json!({"id": 2}), json!({"cat": "y"})))
    })
    .await
    .expect("UPDATE 唯一新值应成功");

    // 自身不变更（UPDATE id=2 SET val=999，cat 不变）→ 允许（排除自身）
    scope_principal(Some(writer()), async {
        db.execute(&update_req("t_uu", json!({"id": 2}), json!({"val": 999})))
    })
    .await
    .expect("UPDATE 不改唯一键应成功");

    let rows = rows_of(&db, "t_uu");
    assert_eq!(rows.len(), 3, "UPDATE 后行数不变");
}

// ───────────────────────── 写失效 / 持久化 ─────────────────────────

#[tokio::test]
async fn index_write_invalidation_keeps_results_correct() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    register_writer(&db);
    setup_cat_table(&router, &db, "t_idx_inv").await;
    router
        .execute("CREATE INDEX idx_cat ON t_idx_inv(cat)")
        .await
        .expect("create index");

    let rows = select_data(&router, "SELECT id FROM t_idx_inv WHERE cat = 'a'").await;
    assert_eq!(rows.len(), 2, "初始应有 2 行 cat='a'");

    scope_principal(Some(writer()), async {
        router
            .execute("UPDATE t_idx_inv SET cat = 'z' WHERE id = 1")
            .await
    })
    .await
    .expect("update");
    let rows = select_data(&router, "SELECT id FROM t_idx_inv WHERE cat = 'a'").await;
    let ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, vec![3], "UPDATE 后 cat='a' 应只剩 id=3（索引失效并回退正确）");
    let rows = select_data(&router, "SELECT id FROM t_idx_inv WHERE cat = 'z'").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"].as_i64().unwrap(), 1);

    scope_principal(Some(writer()), async {
        router
            .execute("DELETE FROM t_idx_inv WHERE id = 3")
            .await
    })
    .await
    .expect("delete");
    let rows = select_data(&router, "SELECT id FROM t_idx_inv WHERE cat = 'a'").await;
    assert!(rows.is_empty(), "DELETE 后 cat='a' 应为空（索引失效并回退正确）");
}

#[tokio::test]
async fn index_metadata_persists_in_entity_graph() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_idx_meta").await;

    router
        .execute("CREATE INDEX idx_cat ON t_idx_meta(cat)")
        .await
        .expect("create index");

    let entity = db.get_entity("t_idx_meta").expect("entity");
    assert!(entity.indexes.contains_key("idx_cat"), "索引应存在于 entity_graph");
    let cols = entity.indexed_columns();
    assert!(cols.contains("cat"), "indexed_columns 应包含 cat");
    assert!(!cols.contains("val"), "未建索引的列不应出现");

    router
        .execute("DROP INDEX idx_cat")
        .await
        .expect("drop index");
    assert!(
        db.get_entity("t_idx_meta").unwrap().indexes.is_empty(),
        "DROP 后元数据应摘除"
    );
}

// ───────────────────────── #47 列重写跨边界正确性：DROP COLUMN 级联索引 ─────────────────────────

#[tokio::test]
async fn drop_column_cascades_dependent_index() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_dc").await;

    // cat 上建索引，再摘 cat：依赖索引应级联删除（否则索引指向不存在列 → 静默错结果）
    router
        .execute("CREATE INDEX idx_dc_cat ON t_dc(cat)")
        .await
        .expect("create index");
    assert!(db.get_entity("t_dc").unwrap().indexes.contains_key("idx_dc_cat"));

    router
        .execute("ALTER TABLE t_dc DROP COLUMN cat")
        .await
        .expect("drop column");
    assert!(
        db.get_entity("t_dc").unwrap().indexes.is_empty(),
        "DROP COLUMN 引用的索引应级联删除，避免悬挂索引"
    );

    // 其余列数据仍正确可读（跨存储‑引擎边界一致性）
    let rows = select_data(&router, "SELECT id, val FROM t_dc WHERE id = 1").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["val"].as_i64().unwrap(), 10);
    // 查询不再返回已删列
    assert!(!rows[0].contains_key("cat"), "已删列不应出现在结果中");
}

#[tokio::test]
async fn drop_column_keeps_unrelated_index() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_dcu").await;

    // 在 val 上建索引，摘无关的 cat：val 索引应保留
    router
        .execute("CREATE INDEX idx_dcu_val ON t_dcu(val)")
        .await
        .expect("create index on val");
    router
        .execute("ALTER TABLE t_dcu DROP COLUMN cat")
        .await
        .expect("drop column cat");
    assert!(
        db.get_entity("t_dcu").unwrap().indexes.contains_key("idx_dcu_val"),
        "与摘列无关的索引应保留"
    );
}

// ───────────────────────── #48 完整二级索引下推：resolver 命中返回行 key ─────────────────────────

#[tokio::test]
async fn index_pushdown_resolver_returns_matched_keys() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_pp").await;
    router
        .execute("CREATE INDEX idx_pp_cat ON t_pp(cat)")
        .await
        .expect("create index");

    // resolver 应命中 cat='a' 的两行（id=1, id=3）
    let mut filters = HashMap::new();
    filters.insert("cat".to_string(), json!("a"));
    let keys = db
        .executor
        .sql_index_probe_keys("t_pp", &filters)
        .expect("resolver 应命中索引");
    let mut ids: Vec<i64> = keys.into_iter().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "#48 resolver 应返回 cat='a' 的存储行 key");

    // 无索引命中的过滤返回 None（回退全扫路径）
    let mut f2 = HashMap::new();
    f2.insert("val".to_string(), json!(999));
    assert!(
        db.executor.sql_index_probe_keys("t_pp", &f2).is_none(),
        "无可用索引时应返回 None（维持原查询路径）"
    );
}

#[tokio::test]
async fn index_pushdown_routes_to_dsqp_on_indexed_filter() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_pd").await;
    router
        .execute("CREATE INDEX idx_pd_cat ON t_pd(cat)")
        .await
        .expect("create index");

    // 走 SQL 路径（SELECT 经 router）：命中索引列 → 结果正确（点查语义等价于下推）。
    let rows = select_data(&router, "SELECT id FROM t_pd WHERE cat = 'a'").await;
    let mut ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 3], "下推路径应返回全部 cat='a' 的行");
}

/// #d 索引下推质量深化：单键列索引支持 `IN (...)` 列表下推（等价于把列 IN 展开为
/// 候选键并集，经二次过滤保证精确）。
///
/// 端到端验证：SQL `WHERE cat IN (...)` 经 translator 直译为 DSQP `{"$in":[...]}` 过滤，
/// cost-arbiter 据此判定索引可用 → 走 `RouteResult::Dsqp` 下推路径（不再回退 DataFusion）。
#[tokio::test]
async fn index_pushdown_in_list_routes_to_dsqp_on_indexed_filter() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_pin").await;
    router
        .execute("CREATE INDEX idx_pin_cat ON t_pin(cat)")
        .await
        .expect("create index");

    // SQL 层（强断言）：WHERE cat IN ('a','b') 必须走 Dsqp 下推路径并返回 id=1,2,3。
    let result = router
        .execute("SELECT id FROM t_pin WHERE cat IN ('a', 'b')")
        .await
        .expect("execute IN select");
    let mut ids = match result {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap())
            .collect::<Vec<i64>>(),
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("cat IN (...) 应经 $in 直译走 Dsqp 索引下推，而非回退 DataFusion")
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 2, 3], "cat IN (a,b) 应返回全部命中索引 cat 属于 a/b 的行");

    // resolver 层：IN 过滤应直接命中索引并返回全部匹配行 key（1,2,3）。
    let mut filters = HashMap::new();
    filters.insert("cat".to_string(), json!({ "$in": ["a", "b"] }));
    let keys = db
        .executor
        .sql_index_probe_keys("t_pin", &filters)
        .expect("resolver 应命中 cat IN 索引");
    let mut ids: Vec<i64> = keys.into_iter().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 2, 3], "resolver 对 cat IN (...) 应返回全部命中行 key");

    // 反例：IN 列表不含任何已存在 cat → 命中空集。
    let mut f2 = HashMap::new();
    f2.insert("cat".to_string(), json!({ "$in": ["z"] }));
    assert!(
        db.executor.sql_index_probe_keys("t_pin", &f2).is_none(),
        "IN 列表全不命中时应返回 None（回退查询路径）"
    );
}

/// #d 索引下推质量深化（续）：单键列索引支持 `NOT IN (...)` 列表下推。
///
/// `WHERE cat NOT IN ('a','b')` 经 sqlparser→DSQP 直译为 `{"$nin": ["a","b"]}`，
/// `probe` 走「索引全键集 − $nin 排除集」实现否定语义下推，router 据此判走 `RouteResult::Dsqp`。
/// 本表 cat 取值：id1=a, id2=b, id3=a, id4=c → NOT IN ('a','b') 仅命中 id=4。
#[tokio::test]
async fn index_pushdown_not_in_list_routes_to_dsqp_on_indexed_filter() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_cat_table(&router, &db, "t_pnin").await;
    router
        .execute("CREATE INDEX idx_pnin_cat ON t_pnin(cat)")
        .await
        .expect("create index");

    // SQL 层（强断言）：WHERE cat NOT IN ('a','b') 必须走 Dsqp 下推路径并返回 id=4。
    let result = router
        .execute("SELECT id FROM t_pnin WHERE cat NOT IN ('a', 'b')")
        .await
        .expect("execute NOT IN select");
    let mut ids = match result {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap())
            .collect::<Vec<i64>>(),
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("cat NOT IN (...) 应经 $nin 直译走 Dsqp 索引下推，而非回退 DataFusion")
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    ids.sort_unstable();
    assert_eq!(ids, vec![4], "cat NOT IN (a,b) 应返回仅 cat=c 的 id=4 行");

    // resolver 层：NOT IN 过滤应直接命中索引并返回排除后的行 key（仅 id=4）。
    let mut filters = HashMap::new();
    filters.insert("cat".to_string(), json!({ "$nin": ["a", "b"] }));
    let keys = db
        .executor
        .sql_index_probe_keys("t_pnin", &filters)
        .expect("resolver 应命中 cat NOT IN 索引");
    let mut ids: Vec<i64> = keys.into_iter().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![4], "resolver 对 cat NOT IN (a,b) 应返回排除后的行 key=4");

    // 反例：NOT IN 覆盖全部已存在 cat → 命中空集 → 返回 None（回退查询路径）。
    let mut f2 = HashMap::new();
    f2.insert("cat".to_string(), json!({ "$nin": ["a", "b", "c"] }));
    assert!(
        db.executor.sql_index_probe_keys("t_pnin", &f2).is_none(),
        "NOT IN 覆盖全部 cat 时应返回 None（回退查询路径）"
    );
}

/// #48 索引下推质量深化（补完）：**多列索引**支持 `IN (...)` 与 `NOT IN (...)` 跨列组合下推。
///
/// 此前 `probe` 仅单键列索引支持 `$in`/`$nin`；多键列索引仅等值（避免笛卡尔积复杂度）。
/// 现统一为「逐列候选集 + 笛卡尔积」：单列退化为原并集/全键−排除集语义，多列取各列候选
/// 笛卡尔积组合复合键（再由 `filter_rows` 二次精确过滤）。`router` 据此判走 `RouteResult::Dsqp`。
///
/// 本表复合取值（cat,val）：id1=(a,10), id2=(a,20), id3=(b,10), id4=(b,20)。
/// `WHERE cat IN ('a','b') AND val NOT IN (10)` → 跨列组合：cat 候选{a,b} × val 候选{20} =
/// 复合键 {a␟20, b␟20} → 命中 id=2,4。
#[tokio::test]
async fn index_pushdown_not_in_list_multi_column_routes_to_dsqp() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_pmn (id INTEGER, cat TEXT, val INTEGER)")
        .await
        .expect("create");
    let data = [
        (1i64, "a", 10i64),
        (2i64, "a", 20i64),
        (3i64, "b", 10i64),
        (4i64, "b", 20i64),
    ];
    for (id, cat, val) in data {
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(id));
        v.insert("cat".to_string(), json!(cat));
        v.insert("val".to_string(), json!(val));
        db.storage().insert("t_pmn", id, v).expect("insert");
    }
    router
        .execute("CREATE INDEX idx_pmn_cat_val ON t_pmn(cat, val)")
        .await
        .expect("create multi-column index");

    // SQL 层（强断言）：跨列 $in/$nin 组合必须走 Dsqp 索引下推路径，返回 id=2,4。
    let result = router
        .execute("SELECT id FROM t_pmn WHERE cat IN ('a', 'b') AND val NOT IN (10)")
        .await
        .expect("execute multi-column IN/NOT IN select");
    let mut ids = match result {
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap())
            .collect::<Vec<i64>>(),
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("跨列 $in/$nin 组合应走 Dsqp 索引下推，而非回退 DataFusion")
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    ids.sort_unstable();
    assert_eq!(
        ids, vec![2, 4],
        "cat IN(a,b) ∧ val NOT IN(10) 应经笛卡尔积复合键返回 id=2,4"
    );

    // resolver 层：组合过滤直接命中多列索引并返回行 key {2,4}。
    let mut filters = HashMap::new();
    filters.insert("cat".to_string(), json!({ "$in": ["a", "b"] }));
    filters.insert("val".to_string(), json!({ "$nin": [10] }));
    let keys = db
        .executor
        .sql_index_probe_keys("t_pmn", &filters)
        .expect("resolver 应命中多列索引跨列 $in/$nin 组合");
    let mut ids: Vec<i64> = keys.into_iter().collect();
    ids.sort_unstable();
    assert_eq!(
        ids, vec![2, 4],
        "resolver 对跨列 $in/$nin 组合应返回 id=2,4（笛卡尔积复合键）"
    );
}
