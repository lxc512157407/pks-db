//! G-07：DEFAULT 非字面量（确定性函数默认值）端到端测试。
//!
//! plan60 §3 G-07：`DEFAULT NOW()` / `DEFAULT CURRENT_TIMESTAMP` 等确定性
//! 函数默认值——CREATE/ALTER 只存**规范形表达式**（`FieldDef.default_expr`），
//! INSERT 缺列时**每行插入时刻**求值（SQL 标准语义，存表达式不存值），
//! 而非 DDL 时刻求值存死。
//!
//! 覆盖面：
//! - CREATE TABLE 内联函数默认值（CURRENT_TIMESTAMP / NOW / CURRENT_TIME）
//! - ALTER COLUMN SET DEFAULT 函数形态（CURRENT_DATE）
//! - 字面量 default 与函数 default_expr 互斥（后设清前设）
//! - DROP DEFAULT 同步清理 default_expr（缺列恢复 NOT NULL 拒绝）
//! - 非白名单函数（RANDOM()）诚实拒绝（fail-closed）

#![cfg(test)]
use super::*;
use std::sync::Arc;

use datafusion::arrow::array::{Array, Int64Array};

/// 从 RouteResult 提取指定列的 i64 值列表（COUNT/聚合断言用）。
fn col_i64s(result: &RouteResult, col: &str) -> Vec<i64> {
    match result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            let mut out = Vec::new();
            for batch in b {
                let schema = batch.schema();
                let (idx, _) = schema
                    .fields()
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.name().eq_ignore_ascii_case(col))
                    .unwrap_or_else(|| panic!("列 {col} 不在结果 schema"));
                let arr = batch
                    .column(idx)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .unwrap_or_else(|| panic!("列 {col} 不是 Int64Array"));
                for i in 0..arr.len() {
                    if !arr.is_null(i) {
                        out.push(arr.value(i));
                    }
                }
            }
            out
        }
        // DSQP 直译路径：data 为行对象数组（HashMap<String, Value>）
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .filter_map(|row| row.get(col).and_then(|v| v.as_i64()))
            .collect(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

/// 从 RouteResult 提取指定列的字符串值列表（含 NULL 过滤；两条路径通吃）。
fn col_strings(result: &RouteResult, col: &str) -> Vec<String> {
    match result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            let mut out = Vec::new();
            for batch in b {
                let schema = batch.schema();
                let (idx, _) = schema
                    .fields()
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.name().eq_ignore_ascii_case(col))
                    .unwrap_or_else(|| panic!("列 {col} 不在结果 schema"));
                let arr = batch
                    .column(idx)
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::StringArray>()
                    .unwrap_or_else(|| panic!("列 {col} 不是 StringArray"));
                for i in 0..arr.len() {
                    if !arr.is_null(i) {
                        out.push(arr.value(i).to_string());
                    }
                }
            }
            out
        }
        RouteResult::Dsqp(resp) => resp
            .data
            .iter()
            .filter_map(|row| row.get(col).and_then(|v| v.as_str().map(|s| s.to_string())))
            .collect(),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    }
}

/// super_admin 上下文执行 INSERT（缺省 RBAC 匿名无写权限）。
async fn insert_as_admin(router: &PksSqlRouter, sql: &str) {
    crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("g07")),
        async {
            router.execute(sql).await.expect("insert should succeed");
        },
    )
    .await;
}

// ────────────────── CREATE TABLE 内联函数默认值 ──────────────────

#[tokio::test]
async fn g07_create_current_timestamp_default_fills_missing_column() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_ts (id INTEGER PRIMARY KEY, ts TIMESTAMP DEFAULT CURRENT_TIMESTAMP)")
        .await
        .expect("create table");

    // 元数据断言：表达式规范形入库，静态 default 为 None
    let entity = db.entity_graph().get("g07_ts").expect("entity").clone();
    let ts_field = entity.fields.iter().find(|f| f.name == "ts").expect("field");
    assert_eq!(ts_field.default_expr.as_deref(), Some("CURRENT_TIMESTAMP"));
    assert!(ts_field.default.is_none(), "函数默认值不应写死为静态字面量");

    // 缺列 INSERT → 每行求值 → 非 NULL
    insert_as_admin(&router, "INSERT INTO g07_ts (id) VALUES (1)").await;
    let r = router
        .execute("SELECT COUNT(*) AS n FROM g07_ts WHERE ts IS NOT NULL")
        .await
        .expect("select");
    assert_eq!(col_i64s(&r, "n"), vec![1], "缺列 INSERT 后 ts 应已被函数默认值填充");
}

#[tokio::test]
async fn g07_default_now_synonym_fills_missing_column() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_now (id INTEGER PRIMARY KEY, ts TIMESTAMP DEFAULT NOW())")
        .await
        .expect("create table");

    let entity = db.entity_graph().get("g07_now").expect("entity").clone();
    let ts_field = entity.fields.iter().find(|f| f.name == "ts").expect("field");
    assert_eq!(ts_field.default_expr.as_deref(), Some("NOW"));

    insert_as_admin(&router, "INSERT INTO g07_now (id) VALUES (1)").await;
    let r = router
        .execute("SELECT COUNT(*) AS n FROM g07_now WHERE ts IS NOT NULL")
        .await
        .expect("select");
    assert_eq!(col_i64s(&r, "n"), vec![1]);
}

#[tokio::test]
async fn g07_current_time_default_fills_missing_column() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_time (id INTEGER PRIMARY KEY, t TIME DEFAULT CURRENT_TIME)")
        .await
        .expect("create table");

    // 元数据断言：CREATE 侧捕获
    let entity = db.entity_graph().get("g07_time").expect("entity").clone();
    let t_field = entity.fields.iter().find(|f| f.name == "t").expect("field");
    assert_eq!(t_field.default_expr.as_deref(), Some("CURRENT_TIME"), "CREATE 侧应捕获 CURRENT_TIME");

    insert_as_admin(&router, "INSERT INTO g07_time (id) VALUES (1)").await;
    // 读回原始值（两条路径通吃），观察实际落库内容
    let r = router.execute("SELECT t FROM g07_time").await.expect("select");
    let vals = col_strings(&r, "t");
    assert_eq!(vals.len(), 1, "缺列 INSERT 后 t 应已被函数默认值填充（非 NULL），实际读回: {vals:?}");
}

// ────────────────── ALTER COLUMN SET DEFAULT 函数形态 ──────────────────

#[tokio::test]
async fn g07_alter_set_default_current_date_evaluated_per_insert() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_date (id INTEGER PRIMARY KEY, d VARCHAR(10))")
        .await
        .expect("create table");
    router
        .execute("ALTER TABLE g07_date ALTER COLUMN d SET DEFAULT CURRENT_DATE")
        .await
        .expect("alter set default");

    // 元数据断言
    let entity = db.entity_graph().get("g07_date").expect("entity").clone();
    let d_field = entity.fields.iter().find(|f| f.name == "d").expect("field");
    assert_eq!(d_field.default_expr.as_deref(), Some("CURRENT_DATE"));
    assert!(d_field.default.is_none());

    // 缺列 INSERT → 读回今天日期（ISO 形 YYYY-MM-DD）
    insert_as_admin(&router, "INSERT INTO g07_date (id) VALUES (1)").await;
    let r = router.execute("SELECT d FROM g07_date").await.expect("select");
    let vals = col_strings(&r, "d");
    assert_eq!(vals.len(), 1, "d 应非 NULL");
    let today = vals[0].clone();
    assert_eq!(today.len(), 10, "ISO 日期形 YYYY-MM-DD，实际: {today}");
    assert_eq!(&today[4..5], "-", "ISO 日期分隔符，实际: {today}");
    assert_eq!(&today[7..8], "-", "ISO 日期分隔符，实际: {today}");
}

// ────────────────── 互斥：字面量 ↔ 函数默认 ──────────────────

#[tokio::test]
async fn g07_set_default_function_clears_previous_literal() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_mx (id INTEGER PRIMARY KEY, c INTEGER DEFAULT 42)")
        .await
        .expect("create table");
    let entity = db.entity_graph().get("g07_mx").expect("entity").clone();
    let c = entity.fields.iter().find(|f| f.name == "c").expect("field");
    assert_eq!(c.default, Some(serde_json::json!(42)));
    assert!(c.default_expr.is_none());

    router
        .execute("ALTER TABLE g07_mx ALTER COLUMN c SET DEFAULT CURRENT_TIMESTAMP")
        .await
        .expect("alter to function default");

    let entity = db.entity_graph().get("g07_mx").expect("entity").clone();
    let c = entity.fields.iter().find(|f| f.name == "c").expect("field");
    assert_eq!(c.default_expr.as_deref(), Some("CURRENT_TIMESTAMP"));
    assert!(c.default.is_none(), "SET DEFAULT 函数形态应清掉旧字面量 42");
}

// ────────────────── DROP DEFAULT 同步清理 ──────────────────

#[tokio::test]
async fn g07_drop_default_clears_function_default_and_restores_not_null_rejection() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_dd (id INTEGER PRIMARY KEY, ts TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP)")
        .await
        .expect("create table");
    // 前置：缺列 INSERT 被 default_expr 填充 → 成功
    insert_as_admin(&router, "INSERT INTO g07_dd (id) VALUES (1)").await;

    router
        .execute("ALTER TABLE g07_dd ALTER COLUMN ts DROP DEFAULT")
        .await
        .expect("drop default");

    // 元数据断言：两条默认通道都清空
    let entity = db.entity_graph().get("g07_dd").expect("entity").clone();
    let ts = entity.fields.iter().find(|f| f.name == "ts").expect("field");
    assert!(ts.default.is_none() && ts.default_expr.is_none(), "DROP DEFAULT 应同步清理 default_expr");

    // 行为断言：NOT NULL 列缺列且无任何默认 → 恢复拒绝
    let err = crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("g07")),
        async { router.execute("INSERT INTO g07_dd (id) VALUES (2)").await },
    )
    .await;
    assert!(err.is_err(), "DROP DEFAULT 后 NOT NULL 列缺列应拒绝");
}

// ────────────────── fail-closed：非白名单函数诚实拒绝 ──────────────────

#[tokio::test]
async fn g07_non_whitelisted_function_default_rejected() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    router
        .execute("CREATE TABLE g07_rj (id INTEGER PRIMARY KEY, c INTEGER)")
        .await
        .expect("create table");

    // RANDOM() 是确定性白名单之外的函数 → SET DEFAULT 诚实报错
    let err = router
        .execute("ALTER TABLE g07_rj ALTER COLUMN c SET DEFAULT RANDOM()")
        .await;
    assert!(err.is_err(), "非白名单函数默认值应诚实拒绝（fail-closed）");
}
