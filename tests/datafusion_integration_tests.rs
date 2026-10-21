//! DataFusion 集成插件 — 集成测试（feature `sql-full`：sql-compat + datafusion-integration）
//!
//! 覆盖两条路径：
//! 1. **DataFusion 直查**（`PksSessionContext`）：SELECT / WHERE / 投影 / 聚合 / JOIN。
//! 2. **双路由**（`PksSqlRouter`）：简单 SQL → DSQP；复杂 SQL（JOIN）→ DataFusion。
//!
//! 全程只读复用 PksDb 公开 API（execute / storage / entity_graph），不改底层。

#![cfg(feature = "sql-full")]

mod common;

use common::TestDbBuilder;
use datafusion::arrow::array::Int64Array;
use datafusion::catalog::TableProvider;
use datafusion::common::stats::Precision;
use pks_db::PksDb;
use pks_db::datafusion::{PksSessionContext, PksSqlRouter, PksTableProvider, RouteResult};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::auth::Principal;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 通过 DSQP 插入一行（也顺便验证 DSQP 写入路径与 DataFusion 读路径解耦）。
/// F1 后 RBAC fail-closed（public 仅 Select），写入以超管身份执行
/// （与 tests/dsqp_metamorphic.rs 同模式）。
fn insert_row(db: &PksDb, table: &str, row: serde_json::Value) {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    use pks_db::auth::Principal;
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: row,
        ..Default::default()
    };
    let resp = scope_with_auth_sync(Some(Principal::super_admin("df-test")), None, || {
        db.execute(&req)
    })
    .expect("insert failed");
    assert_eq!(resp.status, "success", "insert error: {:?}", resp.error);
}

fn total_rows(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> usize {
    batches.iter().map(|b| b.num_rows()).sum()
}

// ===== DataFusion 直查路径（PksSessionContext）=====

#[tokio::test]
async fn datafusion_simple_select() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = &handle.db;
    insert_row(
        db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );

    let ctx = PksSessionContext::new(db);
    let batches = ctx
        .sql(&format!("SELECT * FROM {table}"))
        .await
        .expect("sql failed");
    assert_eq!(total_rows(&batches), 3, "应读回全部 3 行");
}

#[tokio::test]
async fn datafusion_where_filter() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = &handle.db;
    insert_row(
        db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );

    let ctx = PksSessionContext::new(db);
    let batches = ctx
        .sql(&format!("SELECT * FROM {table} WHERE age > 28"))
        .await
        .expect("sql failed");
    // age > 28 → Alice(30), Carol(40)
    assert_eq!(total_rows(&batches), 2, "WHERE age>28 应命中 2 行");
}

#[tokio::test]
async fn datafusion_projection() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = &handle.db;
    insert_row(
        db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );

    let ctx = PksSessionContext::new(db);
    let batches = ctx
        .sql(&format!("SELECT name, age FROM {table}"))
        .await
        .expect("sql failed");
    assert!(!batches.is_empty(), "应至少返回一个 batch");
    assert_eq!(batches[0].num_columns(), 2, "投影应只返回 name, age 两列");
}

#[tokio::test]
async fn datafusion_aggregation() {
    // 聚合是 DSQP 路径做不到、必须靠 DataFusion 的能力——本测试证明其价值。
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = &handle.db;
    insert_row(
        db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );

    let ctx = PksSessionContext::new(db);
    let batches = ctx
        .sql(&format!("SELECT count(*) FROM {table}"))
        .await
        .expect("sql failed");
    let count = batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("count(*) 应为 Int64")
        .value(0);
    assert_eq!(count, 3, "count(*) 应为 3");
}

#[tokio::test]
async fn datafusion_join() {
    // JOIN 是双路由里典型的「复杂查询 → DataFusion」场景。
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = &handle.db;
    insert_row(db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(db, &users, json!({"id": 2, "name": "Bob", "age": 25}));
    insert_row(
        db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );
    insert_row(
        db,
        &orders,
        json!({"id": 101, "user_id": 1, "product": "pen", "amount": 3.0}),
    );
    insert_row(
        db,
        &orders,
        json!({"id": 102, "user_id": 2, "product": "lamp", "amount": 20.0}),
    );

    let ctx = PksSessionContext::new(db);
    let sql =
        format!("SELECT u.name, o.product FROM {users} u JOIN {orders} o ON u.id = o.user_id");
    let batches = ctx.sql(&sql).await.expect("join sql failed");
    assert_eq!(total_rows(&batches), 3, "3 条订单应各 join 出一行");
}

// ===== 双路由（PksSqlRouter）=====

#[tokio::test]
async fn router_simple_sql_goes_dsqp() {
    // 简单 SELECT（可转译 DSQP）→ DSQP 路径
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );

    let router = PksSqlRouter::new(Arc::clone(&db));
    let res = router
        .execute(&format!("SELECT * FROM {table} WHERE age > 20"))
        .await
        .expect("router failed");
    match res {
        RouteResult::Dsqp(resp) => {
            assert_eq!(resp.data.len(), 2, "DSQP 路径应返回 2 行");
        }
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("简单查询应走 DSQP，而非 DataFusion")
        }
        RouteResult::Multi(_) => panic!("简单查询不应产生多结果集（CALL 存储过程专属）"),
    }
}

#[tokio::test]
async fn router_join_goes_datafusion() {
    // JOIN（无法转译 DSQP）→ DataFusion 兜底
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );

    let router = PksSqlRouter::new(Arc::clone(&db));
    let sql = format!("SELECT u.name FROM {users} u JOIN {orders} o ON u.id = o.user_id");
    let res = router.execute(&sql).await.expect("router failed");
    match res {
        RouteResult::DataFusion(batches) => {
            assert_eq!(total_rows(&batches), 1, "JOIN 应返回 1 行");
        }
        RouteResult::DataFusionCacheHit(_) => panic!("首次执行不应命中缓存"),
        RouteResult::Dsqp(_) => panic!("JOIN 应兜底到 DataFusion，而非走 DSQP"),
        RouteResult::Multi(_) => panic!("JOIN 单语句不应产生多结果集（CALL 存储过程专属）"),
    }
}

#[tokio::test]
async fn router_execution_cache_hits_on_repeat() {
    // Phase 2：复杂查询首次走 DataFusion，二次命中执行缓存。
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );

    let router = PksSqlRouter::new(Arc::clone(&db));
    let sql = format!("SELECT u.name FROM {users} u JOIN {orders} o ON u.id = o.user_id");

    // 首次：缓存未命中 → DataFusion 执行
    let res1 = router.execute(&sql).await.expect("first execute failed");
    match &res1 {
        RouteResult::DataFusion(_) => {}
        other => panic!("首次复杂查询应走 DataFusion，实际 {:?}", other),
    }

    // 二次：缓存命中 → DataFusionCacheHit
    let res2 = router.execute(&sql).await.expect("second execute failed");
    let cached_rows = match &res2 {
        RouteResult::DataFusionCacheHit(b) => total_rows(b),
        other => panic!("二次复杂查询应命中缓存，实际 {:?}", other),
    };
    assert_eq!(cached_rows, 1, "缓存命中结果行数应与首次一致");

    // 命中/未命中统计
    let stats = router.cache().stats();
    assert!(stats.hits >= 1, "应至少 1 次命中");
    assert!(stats.misses >= 1, "应至少 1 次未命中");
}

// ===== sql_compat INSERT/DELETE 转译（router 完整 SQL 入口）=====

#[tokio::test]
async fn router_insert_via_dsqp() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    let router = PksSqlRouter::new(Arc::clone(&db));

    let sql =
        format!("INSERT INTO {table} (id, name, age, email) VALUES (1, 'Alice', 30, 'a@x.com')");
    // Debug: 直接转译，确认 columns/data 提取正确
    let stmt = pks_db::sql_compat::parser::parse_sql(&sql)
        .expect("parse")
        .into_iter()
        .next()
        .expect("one stmt");
    let req = pks_db::sql_compat::translator::translate_statement_to_dsqp(stmt).expect("translate");
    assert_eq!(
        req.data,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
        "INSERT 转译 data 错误: {}",
        req.data
    );
    // F1 后 RBAC fail-closed（public 仅 Select）：写语句以超管身份执行
    let res = pks_db::auth::scope_principal(Some(Principal::super_admin("df-test")), router.execute(&sql))
        .await
        .expect("insert execute failed");
    match &res {
        RouteResult::Dsqp(resp) => {
            assert_eq!(resp.status, "success", "INSERT 失败: {:?}", resp.error)
        }
        other => panic!("INSERT 应走 DSQP，实际 {:?}", r3_name(other)),
    }

    // 验证写入成功：SELECT * = 1 行（SELECT * 经修正后走全表扫）
    let sel = format!("SELECT * FROM {table}");
    let res2 = router.execute(&sel).await.expect("select failed");
    match &res2 {
        RouteResult::Dsqp(resp) => assert_eq!(resp.data.len(), 1, "INSERT 后应查到 1 行"),
        other => panic!("SELECT 应走 DSQP，实际 {:?}", r3_name(other)),
    }

    // 验证写入成功：SELECT * = 1 行
    let sel = format!("SELECT * FROM {table}");
    let res2 = router.execute(&sel).await.expect("select failed");
    match &res2 {
        RouteResult::Dsqp(resp) => assert_eq!(resp.data.len(), 1, "INSERT 后应查到 1 行"),
        other => panic!("SELECT 应走 DSQP，实际 {:?}", r3_name(other)),
    }
}

#[tokio::test]
async fn router_delete_via_dsqp_does_not_overdelete() {
    // 关键：DELETE WHERE id=2 必须只删 1 行，绝不能全删（验证 filter 正确性）
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );
    let router = PksSqlRouter::new(Arc::clone(&db));

    // DELETE WHERE name='Bob'（非主键字段；PK id 作 key 存储，字段过滤不命中，故用普通列）
    // F1 后 RBAC fail-closed（public 仅 Select）：写语句以超管身份执行
    let sql = format!("DELETE FROM {table} WHERE name = 'Bob'");
    let res = pks_db::auth::scope_principal(Some(Principal::super_admin("df-test")), router.execute(&sql))
        .await
        .expect("delete execute failed");
    match &res {
        RouteResult::Dsqp(resp) => {
            assert_eq!(resp.status, "success", "DELETE 失败: {:?}", resp.error)
        }
        other => panic!("DELETE 应走 DSQP，实际 {:?}", r3_name(other)),
    }

    // 验证剩 2 行（Alice, Carol），证明没全删
    let sel = format!("SELECT * FROM {table}");
    let res2 = router.execute(&sel).await.expect("select failed");
    match &res2 {
        RouteResult::Dsqp(resp) => assert_eq!(
            resp.data.len(),
            2,
            "DELETE name='Bob' 后应剩 2 行（非全删）"
        ),
        other => panic!("SELECT 应走 DSQP，实际 {:?}", r3_name(other)),
    }
}

// ===== Phase 3：失效管理 =====

#[tokio::test]
async fn router_update_invalidates_cached_complex_read() {
    // 经 router 的写（UPDATE）应失效涉及该表的缓存复杂查询。
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );

    let router = PksSqlRouter::new(Arc::clone(&db));
    let join_sql = format!("SELECT u.name FROM {users} u JOIN {orders} o ON u.id = o.user_id");

    // 首次 JOIN → DataFusion + 写缓存
    let r1 = router.execute(&join_sql).await.expect("join failed");
    assert!(
        matches!(&r1, RouteResult::DataFusion(_)),
        "首次应走 DataFusion"
    );
    // 二次 → 缓存命中
    let r2 = router.execute(&join_sql).await.expect("join repeat failed");
    assert!(
        matches!(&r2, RouteResult::DataFusionCacheHit(_)),
        "二次应命中缓存"
    );

    // UPDATE users（经 router）→ 自动失效涉及 users 的缓存
    // F1 后 RBAC fail-closed（public 仅 Select）：写语句以超管身份执行
    let upd = format!("UPDATE {users} SET age = 31 WHERE id = 1");
    pks_db::auth::scope_principal(Some(Principal::super_admin("df-test")), router.execute(&upd))
        .await
        .expect("update failed");

    // 再次 JOIN → 缓存已被失效，重新走 DataFusion（而非 CacheHit）
    let r3 = router
        .execute(&join_sql)
        .await
        .expect("join after update failed");
    assert!(
        matches!(&r3, RouteResult::DataFusion(_)),
        "UPDATE 后缓存应失效、重新执行，实际 {:?}",
        r3_name(&r3)
    );
}

#[tokio::test]
async fn explicit_invalidate_for_sql_after_external_delete() {
    // 外部直写 PksDb 后，显式调用 invalidate_for_sql 失效（DDL/DELETE 都能识别）。
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );

    let router = PksSqlRouter::new(Arc::clone(&db));
    let join_sql = format!("SELECT u.name FROM {users} u JOIN {orders} o ON u.id = o.user_id");
    router.execute(&join_sql).await.expect("fill cache");
    assert!(
        matches!(
            &router.execute(&join_sql).await.unwrap(),
            RouteResult::DataFusionCacheHit(_)
        ),
        "应已命中缓存"
    );

    // 模拟外部 DELETE 后显式失效
    router.invalidate_for_sql(&format!("DELETE FROM {users} WHERE id = 1"));
    let r = router.execute(&join_sql).await.expect("re-execute failed");
    assert!(
        matches!(&r, RouteResult::DataFusion(_)),
        "DELETE 失效后应重新执行，实际 {:?}",
        r3_name(&r)
    );
}

#[tokio::test]
async fn ddl_invalidates_all_cache() {
    // DDL（DROP/CREATE/ALTER）→ schema 变更 → 清空全部缓存。
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );

    let router = PksSqlRouter::new(Arc::clone(&db));
    let join_sql = format!("SELECT u.name FROM {users} u JOIN {orders} o ON u.id = o.user_id");
    router.execute(&join_sql).await.expect("fill cache");
    router.execute(&join_sql).await.expect("hit cache");

    // DDL → invalidate_all
    router.invalidate_for_sql("DROP TABLE irrelevant");
    let r = router.execute(&join_sql).await.expect("after ddl failed");
    assert!(
        matches!(&r, RouteResult::DataFusion(_)),
        "DDL 后应清空全部缓存、重新执行，实际 {:?}",
        r3_name(&r)
    );
}

/// 测试断言用的变体名（仅用于 panic 信息）。
fn r3_name(r: &RouteResult) -> &'static str {
    match r {
        RouteResult::Dsqp(_) => "Dsqp",
        RouteResult::DataFusion(_) => "DataFusion",
        RouteResult::DataFusionCacheHit(_) => "DataFusionCacheHit",
        RouteResult::Multi(_) => "Multi",
    }
}

// ===== PaxBackend：filter 下推真实剪枝验证 =====

#[tokio::test]
async fn pax_backend_smoke_with_datafusion() {
    // 决定性测试：复现 PaxBackend 自带 test_pax_scan_filtered 的用法（裸值等值过滤），
    // 但走 PksDbBuilder.with_engine("pax") 路径，确认后端 + DataFusion 集成。
    use pks_db::engine::PksDbBuilder;
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    let db = PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("pax build");
    use pks_db::auth::principal_context::scope_with_auth_sync;
    use pks_db::auth::Principal;
    scope_with_auth_sync(Some(Principal::super_admin("df-test")), None, || {
        db.create_table(EntityDef {
            table_name: "users".into(),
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
                    name: "status".into(),
                    field_type: FieldType::String,
                    indexed: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
    })
    .expect("create_table");
    for i in 0..100i64 {
        let status = if i % 2 == 0 { "inactive" } else { "active" };
        insert_row(&db, "users", json!({"id": i, "status": status}));
    }

    // 直接 scan_filtered，裸值等值（PaxBackend 支持的格式）
    let mut f = HashMap::new();
    f.insert("status".to_string(), json!("inactive"));
    let rows = db
        .storage()
        .scan_filtered("users", &f)
        .expect("scan_filtered");
    assert_eq!(
        rows.len(),
        50,
        "PaxBackend 裸值等值过滤应返回 50 行，实际 {}",
        rows.len()
    );

    // DataFusion 路径全扫（无过滤）
    let ctx = PksSessionContext::new(&db);
    let total = ctx
        .sql("SELECT count(*) FROM users")
        .await
        .expect("total sql failed")[0]
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("count Int64")
        .value(0);
    assert_eq!(total, 100, "全表 count 应为 100");

    // DataFusion 等值过滤：经 my-pushdown 翻成裸值 {status: "inactive"} → PaxBackend scan_filtered（索引/bloom 剪枝）
    let matched = ctx
        .sql("SELECT count(*) FROM users WHERE status = 'inactive'")
        .await
        .expect("eq sql failed")[0]
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("count Int64")
        .value(0);
    assert_eq!(matched, 50, "status='inactive' 经等值下推应命中 50 行");
}

// ===== Phase 4：统计信息（CBO）=====

#[test]
fn table_provider_reports_exact_row_count() {
    // statistics() 向 DataFusion 报告精确行数，供 CBO 选计划。
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = &handle.db;
    insert_row(
        db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );

    let entity = Arc::new(db.get_entity(&table).expect("entity 应存在"));
    let provider = PksTableProvider::new(db.storage(), &table, entity);
    let stats = provider.statistics().expect("应返回统计");
    assert_eq!(stats.num_rows, Precision::Exact(3), "行数应为精确值 3");
}

#[test]
fn filter_pushdown_marks_comparison_exact() {
    // filter 下推：列 op 字面量（=,>,>=,<,<=,!=）→ Exact；列 op 列 → Unsupported。
    use datafusion::logical_expr::{TableProviderFilterPushDown, col, lit};
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let entity = Arc::new(handle.db.get_entity(&table).expect("entity 应存在"));
    let provider = PksTableProvider::new(handle.db.storage(), &table, entity);

    // age = 28 → 等值可下推
    let eq = col("age").eq(lit(28i64));
    let d1 = provider
        .supports_filters_pushdown(&[&eq])
        .expect("pushdown decision");
    assert_eq!(d1, vec![TableProviderFilterPushDown::Exact], "等值应可下推");

    // age >= 28 → 范围算子声明 Inexact（plan30）：谓词传入 scan() 供
    // build_range_hints 提取 RangeHint 做块级 zone map 剪枝，DataFusion
    // FilterExec 保留兜底（Inexact = "可能应用"，多扫不算错）。此前返回
    // Unsupported 会导致 optimizer 把谓词挡在 TableScan.filters 之外，
    // 剪枝拿不到谓词（datafusion-optimizer push_down_filter.rs 只把
    // 非 Unsupported 谓词放进 scan.filters）。
    let gte = col("age").gt_eq(lit(28i64));
    let d2 = provider
        .supports_filters_pushdown(&[&gte])
        .expect("pushdown decision");
    assert_eq!(
        d2,
        vec![TableProviderFilterPushDown::Inexact],
        "范围算子应声明 Inexact（谓词进 scan 供剪枝，FilterExec 兜底）"
    );

    // age > id（列 op 列）→ 不可下推
    let col_op_col = col("age").gt(col("id"));
    let d3 = provider
        .supports_filters_pushdown(&[&col_op_col])
        .expect("pushdown decision");
    assert_eq!(
        d3,
        vec![TableProviderFilterPushDown::Unsupported],
        "列 op 列不下推"
    );
}

// ===== SQL 覆盖扩展：ORDER BY / LIMIT / CTE / 子查询 =====

#[tokio::test]
async fn router_order_by_via_dsqp() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );
    let router = PksSqlRouter::new(Arc::clone(&db));
    let res = router
        .execute(&format!("SELECT * FROM {table} ORDER BY age DESC"))
        .await
        .expect("execute");
    match &res {
        RouteResult::Dsqp(resp) => {
            assert_eq!(resp.data.len(), 3, "应返回 3 行");
            let ages: Vec<i64> = resp
                .data
                .iter()
                .map(|r| r.get("age").and_then(|v| v.as_i64()).unwrap_or(0))
                .collect();
            assert_eq!(
                ages,
                vec![40, 30, 25],
                "ORDER BY age DESC 应降序，实际 {:?}",
                ages
            );
        }
        other => panic!("ORDER BY 应走 DSQP，实际 {:?}", r3_name(other)),
    }
}

#[tokio::test]
async fn router_limit_via_dsqp() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    for i in 1..=5i64 {
        insert_row(
            &db,
            &table,
            json!({"id": i, "name": format!("u{i}"), "age": i, "email": format!("u{i}@x")}),
        );
    }
    let router = PksSqlRouter::new(Arc::clone(&db));
    let res = router
        .execute(&format!("SELECT * FROM {table} LIMIT 2"))
        .await
        .expect("execute");
    match &res {
        RouteResult::Dsqp(resp) => assert_eq!(resp.data.len(), 2, "LIMIT 2 应返回 2 行"),
        other => panic!("LIMIT 应走 DSQP，实际 {:?}", r3_name(other)),
    }
}

#[tokio::test]
async fn router_cte_goes_datafusion() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );
    let router = PksSqlRouter::new(Arc::clone(&db));
    // WITH young AS (... age<35) → DataFusion 处理 CTE；young = Alice(30),Bob(25) = 2 行
    let res = router
        .execute(&format!(
            "WITH young AS (SELECT * FROM {table} WHERE age < 35) SELECT * FROM young"
        ))
        .await
        .expect("execute");
    let n = match &res {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => total_rows(b),
        other => panic!("CTE 应走 DataFusion，实际 {:?}", r3_name(other)),
    };
    assert_eq!(n, 2, "CTE young(age<35) 应返回 2 行");
}

#[tokio::test]
async fn router_subquery_in_where_goes_datafusion() {
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(&db, &users, json!({"id": 2, "name": "Bob", "age": 25}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );
    let router = PksSqlRouter::new(Arc::clone(&db));
    // WHERE id IN (SELECT user_id FROM orders) → DataFusion；仅 Alice(1) 有订单
    let res = router
        .execute(&format!(
            "SELECT * FROM {users} WHERE id IN (SELECT user_id FROM {orders})"
        ))
        .await
        .expect("execute");
    let n = match &res {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => total_rows(b),
        other => panic!("子查询应走 DataFusion，实际 {:?}", r3_name(other)),
    };
    assert_eq!(n, 1, "仅有订单的 Alice 应返回 1 行");
}

// ===== SQL 边界覆盖：CAST / CASE / 函数 / 算术 / OR / IN / IS NULL =====

/// 从 RouteResult 取行数。
fn route_row_count(r: &RouteResult) -> usize {
    match r {
        RouteResult::Dsqp(resp) => resp.data.len(),
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => total_rows(b),
        RouteResult::Multi(rs) => rs.iter().map(route_row_count).sum(),
    }
}

/// 建 users 表 + 3 行（Alice 30 / Bob 25 / Carol 40）+ router。
fn setup_users_router() -> (PksSqlRouter, String) {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 3, "name": "Carol", "age": 40, "email": "c@x.com"}),
    );
    (PksSqlRouter::new(db), table)
}

#[tokio::test]
async fn sql_function_upper() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT UPPER(name) FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "UPPER(name) 应返回 3 行");
}

#[tokio::test]
async fn sql_cast() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT CAST(age AS BIGINT) FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "CAST 应返回 3 行");
}

#[tokio::test]
async fn sql_case_when() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT CASE WHEN age > 30 THEN 'old' ELSE 'young' END FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "CASE WHEN 应返回 3 行");
}

#[tokio::test]
async fn sql_arithmetic() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT age + 1 FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "age+1 应返回 3 行");
}

#[tokio::test]
async fn sql_or_condition() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} WHERE age = 30 OR age = 40"))
        .await
        .expect("exec");
    assert_eq!(
        route_row_count(&r),
        2,
        "age=30 OR age=40 应返回 2 行（Alice, Carol）"
    );
}

#[tokio::test]
async fn sql_in_list() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} WHERE id IN (1, 3)"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 2, "id IN (1,3) 应返回 2 行");
}

#[tokio::test]
async fn sql_is_null() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} WHERE email IS NULL"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 0, "email 均非 NULL，应返回 0 行");
}

#[tokio::test]
async fn sql_abs_function() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT ABS(age) FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "ABS(age) 应返回 3 行");
}

// ===== HTTP /sql 接 router（execute_rows + handle_sql_post）=====

#[tokio::test]
async fn router_execute_rows_json() {
    let (router, table) = setup_users_router();
    let rows = router
        .execute_rows(&format!("SELECT name, age FROM {table} WHERE age > 28"))
        .await
        .expect("execute_rows");
    assert_eq!(rows.len(), 2, "age>28 → Alice, Carol 共 2 行");
    assert!(rows.iter().all(|r| r.is_object()), "每行应为 JSON 对象");
}

#[tokio::test]
async fn http_sql_handler_returns_rows() {
    use pks_db::sql_compat::SqlRequest;
    use pks_db::mcp::sql_http_handler::handle_sql_post;
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    // POST /sql → handle_sql_post → 经 PksSqlRouter（缓存+DataFusion 兜底）
    let resp = handle_sql_post(
        SqlRequest {
            sql: format!("SELECT * FROM {table}"),
            transaction_id: None,
        },
        &db,
    )
    .await;
    assert!(resp.success, "handler 应成功: {:?}", resp.message);
    assert_eq!(resp.rows.len(), 2, "应返回 2 行");
}

#[tokio::test]
async fn http_sql_handler_complex_via_datafusion() {
    // 复杂查询（JOIN）经 handler → router → DataFusion，验证 HTTP 路径也走 DataFusion 兜底
    use pks_db::sql_compat::SqlRequest;
    use pks_db::mcp::sql_http_handler::handle_sql_post;
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );
    let sql = format!("SELECT u.name FROM {users} u JOIN {orders} o ON u.id = o.user_id");
    let resp = handle_sql_post(SqlRequest { sql, transaction_id: None }, &db).await;
    assert!(resp.success, "JOIN handler 应成功: {:?}", resp.message);
    assert_eq!(resp.rows.len(), 1, "JOIN 应返回 1 行");
}

// ===== SQL 边界批次 2：DISTINCT / LEFT JOIN / BETWEEN / LIKE / 聚合 / 集合 / 自连接 / 子查询 =====

fn setup_users_dup_router() -> (PksSqlRouter, String) {
    let handle = TestDbBuilder::new().with_users_table().build();
    let table = handle.first_table().to_string();
    let db = Arc::new(handle.db);
    insert_row(
        &db,
        &table,
        json!({"id": 1, "name": "Alice", "age": 30, "email": "a@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 2, "name": "Bob", "age": 25, "email": "b@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 3, "name": "Ann", "age": 30, "email": "c@x.com"}),
    );
    insert_row(
        &db,
        &table,
        json!({"id": 4, "name": "Carol", "age": 40, "email": "d@x.com"}),
    );
    (PksSqlRouter::new(db), table)
}

#[tokio::test]
async fn sql_distinct() {
    let (router, table) = setup_users_dup_router();
    let r = router
        .execute(&format!("SELECT DISTINCT age FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "DISTINCT age 应去重为 3");
}

#[tokio::test]
async fn sql_between() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT * FROM {table} WHERE age BETWEEN 26 AND 35"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 1, "BETWEEN 26..35 应只命中 Alice(30)");
}

#[tokio::test]
async fn sql_like() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} WHERE name LIKE 'A%'"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 1, "LIKE 'A%' 应只命中 Alice");
}

#[tokio::test]
async fn sql_not_in() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} WHERE id NOT IN (1, 2)"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 1, "NOT IN (1,2) 应只命中 Carol(id=3)");
}

#[tokio::test]
async fn sql_sum_avg() {
    let (router, table) = setup_users_router();
    let rows = router
        .execute_rows(&format!("SELECT SUM(age) FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(rows.len(), 1);
    let sum = rows[0]
        .as_object()
        .and_then(|o| o.values().next())
        .and_then(|v| v.as_f64());
    assert_eq!(sum, Some(95.0), "SUM(age)=95，实际 {:?}", rows[0]);
}

#[tokio::test]
async fn sql_group_by_having() {
    let (router, table) = setup_users_dup_router();
    let rows = router
        .execute_rows(&format!(
            "SELECT age, COUNT(*) FROM {table} GROUP BY age HAVING COUNT(*) >= 2"
        ))
        .await
        .expect("exec");
    assert_eq!(
        rows.len(),
        1,
        "GROUP BY age HAVING count>=2 应只返回 age=30 一组"
    );
}

#[tokio::test]
async fn sql_coalesce() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT COALESCE(email, 'none') FROM {table}"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "COALESCE 应返回 3 行");
}

#[tokio::test]
async fn sql_union_all() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT id FROM {table} WHERE age > 28 UNION ALL SELECT id FROM {table} WHERE age < 28"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "UNION ALL 应返回 3 行");
}

#[tokio::test]
async fn sql_self_join() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT a.name FROM {table} a JOIN {table} b ON a.age = b.age AND a.id <> b.id"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 0, "无同龄人对，自连接应返回 0 行");
}

#[tokio::test]
async fn sql_scalar_subquery() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT name, (SELECT MAX(age) FROM {table}) AS mx FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "标量子查询应返回 3 行");
}

#[tokio::test]
async fn sql_multi_col_order_by() {
    let (router, table) = setup_users_dup_router();
    let r = router
        .execute(&format!(
            "SELECT * FROM {table} ORDER BY age ASC, name DESC"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 4, "多列 ORDER BY 应返回全部 4 行");
}

#[tokio::test]
async fn sql_limit_offset() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} LIMIT 1 OFFSET 1"))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 1, "LIMIT 1 OFFSET 1 应返回 1 行");
}

#[tokio::test]
async fn sql_nested_and_or() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT * FROM {table} WHERE (age > 28 AND age < 35) OR age = 40"
        ))
        .await
        .expect("exec");
    assert_eq!(
        route_row_count(&r),
        2,
        "嵌套 AND/OR 应命中 Alice(30), Carol(40)"
    );
}

#[tokio::test]
async fn sql_left_join() {
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(&db, &users, json!({"id": 2, "name": "Bob", "age": 25}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );
    let router = PksSqlRouter::new(db);
    let r = router
        .execute(&format!(
            "SELECT u.name FROM {users} u LEFT JOIN {orders} o ON u.id = o.user_id"
        ))
        .await
        .expect("exec");
    assert_eq!(
        route_row_count(&r),
        2,
        "LEFT JOIN 应保留无订单的 Bob，共 2 行"
    );
}

// ===== SQL 边界批次 3：窗口/递归 CTE/集合运算/EXISTS/FROM子查询/NULL逻辑/类型/函数 =====

#[tokio::test]
async fn sql_window_rank() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT name, RANK() OVER (ORDER BY age DESC) AS rk FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "RANK 窗口函数应返回 3 行");
}

#[tokio::test]
async fn sql_window_row_number() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT name, ROW_NUMBER() OVER (ORDER BY age) AS rn FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "ROW_NUMBER 窗口函数应返回 3 行");
}

#[tokio::test]
async fn sql_recursive_cte() {
    let (router, _table) = setup_users_router();
    let r = router
        .execute("WITH RECURSIVE seq(n) AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM seq WHERE n < 5) SELECT * FROM seq")
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 5, "递归 CTE 应生成 1..5 = 5 行");
}

#[tokio::test]
async fn sql_intersect() {
    let (router, table) = setup_users_router(); // ages 30,25,40
    let r = router
        .execute(&format!(
            "SELECT age FROM {table} WHERE age > 20 INTERSECT SELECT age FROM {table} WHERE age < 35"
        ))
        .await
        .expect("exec");
    // age>20: (30,25,40); age<35: {30,25} → INTERSECT: {30,25} = 2
    assert_eq!(route_row_count(&r), 2, "INTERSECT 应返回 (25,30) = 2 行");
}

#[tokio::test]
async fn sql_except() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT age FROM {table} EXCEPT SELECT age FROM {table} WHERE age = 30"
        ))
        .await
        .expect("exec");
    // (30,25,40) EXCEPT (30) = (25,40) = 2
    assert_eq!(route_row_count(&r), 2, "EXCEPT 应返回 (25,40) = 2 行");
}

#[tokio::test]
async fn sql_exists() {
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(&db, &users, json!({"id": 2, "name": "Bob", "age": 25})); // 无订单
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );
    let router = PksSqlRouter::new(db);
    let r = router
        .execute(&format!(
            "SELECT name FROM {users} WHERE EXISTS (SELECT 1 FROM {orders} WHERE user_id = {users}.id)"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 1, "EXISTS 应只返回有订单的 Alice");
}

#[tokio::test]
async fn sql_subquery_in_from() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT * FROM (SELECT name, age FROM {table} WHERE age > 28) sub"
        ))
        .await
        .expect("exec");
    assert_eq!(
        route_row_count(&r),
        2,
        "FROM 子查询 age>28 → Alice,Carol = 2 行"
    );
}

#[tokio::test]
async fn sql_multi_aggregation() {
    let (router, table) = setup_users_router();
    let rows = router
        .execute_rows(&format!(
            "SELECT COUNT(*), SUM(age), AVG(age), MIN(age), MAX(age) FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(rows.len(), 1, "多聚合应返回 1 行");
    let obj = rows[0].as_object().expect("行应为对象");
    assert_eq!(obj.len(), 5, "应有 5 个聚合列");
}

#[tokio::test]
async fn sql_null_comparison() {
    // SQL 三值逻辑：age = NULL 恒为 unknown → 0 行（不能静默丢弃返回全表）
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT * FROM {table} WHERE age = NULL"))
        .await
        .expect("exec");
    assert_eq!(
        route_row_count(&r),
        0,
        "age = NULL 应返回 0 行（三值逻辑），实际可能静默丢弃返回全表"
    );
}

#[tokio::test]
async fn sql_float_literal_where() {
    // 浮点字面量在 WHERE（经聚合→DataFusion→下推）：age > 25.5
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!("SELECT SUM(age) FROM {table} WHERE age > 25.5"))
        .await
        .expect("exec");
    // age>25.5: Alice(30),Carol(40) → SUM=70
    assert_eq!(route_row_count(&r), 1, "聚合应返回 1 行");
}

#[tokio::test]
async fn sql_string_functions() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT LENGTH(name), UPPER(name), LOWER(name) FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "字符串函数应返回 3 行");
}

#[tokio::test]
async fn sql_math_functions() {
    let (router, table) = setup_users_router();
    let r = router
        .execute(&format!(
            "SELECT ROUND(age * 1.5), FLOOR(age / 7.0) FROM {table}"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 3, "数学函数应返回 3 行");
}

#[tokio::test]
async fn sql_three_table_join() {
    let handle = TestDbBuilder::new().with_users_orders().build();
    let users = handle.tables[0].clone();
    let orders = handle.tables[1].clone();
    let db = Arc::new(handle.db);
    // 借 users 做 3 表自连接（users × users × orders 等价）
    insert_row(&db, &users, json!({"id": 1, "name": "Alice", "age": 30}));
    insert_row(
        &db,
        &orders,
        json!({"id": 100, "user_id": 1, "product": "book", "amount": 12.5}),
    );
    let router = PksSqlRouter::new(db);
    let r = router
        .execute(&format!(
            "SELECT a.name FROM {users} a JOIN {users} b ON a.id = b.id JOIN {orders} o ON a.id = o.user_id"
        ))
        .await
        .expect("exec");
    assert_eq!(route_row_count(&r), 1, "3 表 JOIN 应返回 1 行");
}

// ============================================================================
// plan30 Q6 回归锚：Decimal 列范围谓词的块级剪枝不得误剪
// ============================================================================

/// DF54 `ScalarValue::Decimal128(Option<i128>, precision, scale)` 字段序陷阱：
/// bound_value 曾把第 2 字段 precision(15) 当 scale，`qty < 24.0` 的剪枝界
/// 从 Decimal128(2400, 2)（=24.00）变成 Decimal128(2400, 15)（=2.4e-12），
/// 全部块 zone map 与之交空被剪光 → COUNT=0 / SUM=NULL（TPC-H Q6 值级门
/// 暴露：PKS 返回 NULL vs DuckDB 11298959917）。
///
/// 本测试走 bench 真实链路：DSQP 批量 Insert（PaxTable buffer 满 1024 flush
/// 成块，Decimal 列 zone 为 Decimal128 形态）→ DF SQL 范围过滤。数据 qty
/// 1..=50 均匀循环 → 任何成块的 zone 都跨 24 → 正确剪枝一个块都不能剪。
#[tokio::test]
async fn decimal_range_prune_keeps_all_matching_rows() {
    use pks_db::entity::{EntityDef, FieldDef, FieldType};

    let entity = EntityDef {
        table_name: "dec_prune".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "qty".into(),
                field_type: FieldType::Decimal { precision: 15, scale: 2 },
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let handle = TestDbBuilder::new().with_table(entity).build();
    let table = handle.tables[0].clone(); // with_table 附加唯一后缀，取真实表名
    let db = &handle.db;

    // 3×1000 行（buffer 2×1024 成块 + 952 尾块），qty=1..=50 循环。
    // qty < 24 ⇔ qty ∈ {1..=23} ⇔ d%50 ∈ {0..=22} → 每 50 行 23 行，
    // 3000/50×23 = 1380。
    for batch in 0..3i64 {
        let rows: Vec<_> = (0..1000)
            .map(|i| {
                let d = batch * 1000 + i;
                json!({"id": d, "qty": format!("{}.00", 1 + (d % 50))})
            })
            .collect();
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.clone(),
            data: json!(rows),
            ..Default::default()
        };
        use pks_db::auth::principal_context::scope_with_auth_sync;
        let resp = scope_with_auth_sync(Some(Principal::super_admin("df-test")), None, || {
            db.execute(&req)
        })
        .expect("insert failed");
        assert_eq!(resp.status, "success", "insert error: {:?}", resp.error);
    }

    let ctx = PksSessionContext::new(db);
    let batches = ctx
        .sql(&format!("SELECT COUNT(*) FROM {table} WHERE qty < 24.0"))
        .await
        .expect("sql failed");
    let count = batches
        .iter()
        .filter_map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<Int64Array>()
                .map(|a| a.value(0))
        })
        .sum::<i64>();
    assert_eq!(
        count, 1380,
        "Decimal 范围剪枝误剪：块 zone 全跨 24 却被剪（precision/scale 字段序回归）"
    );
}
