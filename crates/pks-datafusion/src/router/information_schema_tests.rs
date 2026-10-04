//! information_schema 元数据视图测试（plan60 G-06）。
//!
//! 验收标准（plan60 §3 G-06）：
//! - ORM 风格探查 SQL（`SELECT column_name, data_type FROM information_schema.columns
//!   WHERE table_name='t'`）返回正确元数据（类型名为标准 SQL 记法，非 Arrow Debug 记法）；
//! - 约束元数据可见（table_constraints / key_column_usage / referential_constraints /
//!   check_constraints 从 EntityDef 的 PK/UNIQUE/CHECK/FK 投影）。

#![cfg(test)]
use super::*;
use serde_json::json;
use std::collections::HashMap;

use datafusion::arrow::array::{Array, StringArray};

/// 从 RouteResult 提取指定列的字符串值列表（DataFusion 路径）。
fn col_strings(result: &RouteResult, col: &str) -> Vec<String> {
    let batches = match result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b,
        RouteResult::Dsqp(resp) => {
            panic!("期望 DataFusion 路径，实际 DSQP: {:?}", resp.data.len())
        }
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let (idx, _) = schema
            .fields()
            .iter()
            .enumerate()
            .find(|(_, f)| f.name().eq_ignore_ascii_case(col))
            .unwrap_or_else(|| panic!("列 {col} 不在结果 schema: {:?}", schema.fields()));
        let arr = batch
            .column(idx)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap_or_else(|| panic!("列 {col} 不是 StringArray"));
        for i in 0..arr.len() {
            if !arr.is_null(i) {
                out.push(arr.value(i).to_string());
            }
        }
    }
    out
}

fn col_strings_opt(result: &RouteResult, col: &str) -> Vec<Option<String>> {
    let batches = match result {
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b,
        RouteResult::Dsqp(_) => panic!("期望 DataFusion 路径"),
        // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
        RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
    };
    let mut out = Vec::new();
    for batch in batches {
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
            .downcast_ref::<StringArray>()
            .expect("列不是 StringArray");
        for i in 0..arr.len() {
            out.push(if arr.is_null(i) { None } else { Some(arr.value(i).to_string()) });
        }
    }
    out
}

/// 建一个带全套约束的表：
/// - 主键 id（I64）
/// - 唯一索引 uk_t_email (email)
/// - CHECK chk_t_age (age >= 0)
/// - FK fk_t_dept → t_dept(id)
async fn setup_catalog(router: &PksSqlRouter) {
    router.execute("CREATE TABLE t_dept (id INTEGER PRIMARY KEY, dname VARCHAR(64))").await.expect("create dept");
    router
        .execute(
            "CREATE TABLE t_emp (\
             id INTEGER PRIMARY KEY, \
             email VARCHAR(128), \
             age INTEGER, \
             dept_id INTEGER, \
             salary DECIMAL(10,2), \
             UNIQUE (email), \
             CHECK (age >= 0), \
             FOREIGN KEY (dept_id) REFERENCES t_dept(id))",
        )
        .await
        .expect("create emp");
    // 触发 provider 注册（information_schema 反映 catalog）
    router.execute("SELECT * FROM t_emp LIMIT 0").await.expect("scan");
}

// ────────────────── 红绿验证：实现前 table_constraints 应 not found ──────────────────

#[tokio::test]
async fn g06_table_constraints_visible() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    let result = router
        .execute(
            "SELECT constraint_name, constraint_type FROM information_schema.table_constraints \
             WHERE table_name = 't_emp'",
        )
        .await
        .expect("information_schema.table_constraints 必须可查");
    let names = col_strings(&result, "constraint_name");
    let types = col_strings(&result, "constraint_type");
    assert!(names.contains(&"PRIMARY".to_string()) || names.iter().any(|n| n.contains("pk")),
        "PK 约束必须在 table_constraints 中，实际: {names:?}");
    assert!(types.iter().any(|t| t == "PRIMARY KEY"), "约束类型 PRIMARY KEY 缺失: {types:?}");
    assert!(types.iter().any(|t| t == "UNIQUE"), "约束类型 UNIQUE 缺失: {types:?}");
    assert!(types.iter().any(|t| t == "CHECK"), "约束类型 CHECK 缺失: {types:?}");
    assert!(types.iter().any(|t| t == "FOREIGN KEY"), "约束类型 FOREIGN KEY 缺失: {types:?}");
}

#[tokio::test]
async fn g06_key_column_usage_columns() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    let result = router
        .execute(
            "SELECT column_name FROM information_schema.key_column_usage \
             WHERE table_name = 't_emp' ORDER BY column_name",
        )
        .await
        .expect("information_schema.key_column_usage 必须可查");
    let cols = col_strings(&result, "column_name");
    assert!(cols.contains(&"id".to_string()), "PK 列必须在 key_column_usage: {cols:?}");
    assert!(cols.contains(&"email".to_string()), "UNIQUE 列必须在 key_column_usage: {cols:?}");
    assert!(cols.contains(&"dept_id".to_string()), "FK 列必须在 key_column_usage: {cols:?}");
}

#[tokio::test]
async fn g06_referential_constraints_rules() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    let result = router
        .execute(
            "SELECT constraint_name, update_rule, delete_rule FROM information_schema.referential_constraints",
        )
        .await
        .expect("information_schema.referential_constraints 必须可查");
    let names = col_strings(&result, "constraint_name");
    assert_eq!(names.len(), 1, "恰好一条 FK 约束: {names:?}");
    let updates = col_strings(&result, "update_rule");
    let deletes = col_strings(&result, "delete_rule");
    // 默认 NO ACTION（= RESTRICT 语义，标准 information_schema 报 NO ACTION）
    assert!(updates.iter().all(|r| r == "NO ACTION"), "update_rule 默认 NO ACTION: {updates:?}");
    assert!(deletes.iter().all(|r| r == "NO ACTION"), "delete_rule 默认 NO ACTION: {deletes:?}");
}

#[tokio::test]
async fn g06_check_constraints_clause() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    let result = router
        .execute("SELECT constraint_name, check_clause FROM information_schema.check_constraints")
        .await
        .expect("information_schema.check_constraints 必须可查");
    let clauses = col_strings(&result, "check_clause");
    assert!(
        clauses.iter().any(|c| c.replace(' ', "").contains("age>=0")),
        "CHECK 子句必须可见: {clauses:?}"
    );
}

// ────────────────── ORM 探查主形态：columns 元数据 ──────────────────

#[tokio::test]
async fn g06_columns_standard_type_names() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    let result = router
        .execute(
            "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
             WHERE table_name = 't_emp' ORDER BY ordinal_position",
        )
        .await
        .expect("information_schema.columns 必须可查（ORM 探查主形态）");
    let names = col_strings(&result, "column_name");
    assert_eq!(names.len(), 5, "t_emp 5 个可见列: {names:?}");

    let types = col_strings(&result, "data_type");
    // 标准 SQL 类型名（非 Arrow Debug 记法如 Int64/Utf8）——ORM dialect 类型映射的前提
    assert!(types.iter().any(|t| t == "bigint"), "INTEGER 列应报标准类型名 bigint: {types:?}");
    assert!(
        types.iter().any(|t| t.contains("character varying") || t == "varchar"),
        "VARCHAR 列应报标准类型名: {types:?}"
    );
    assert!(
        types.iter().any(|t| t == "numeric"),
        "DECIMAL 列应报标准类型名 numeric: {types:?}"
    );

    // PK 列 is_nullable = NO
    let mut nullable_by_col = Vec::new();
    {
        let batches = match &result {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b,
            RouteResult::Dsqp(_) => panic!("期望 DataFusion 路径"),
            // G-09：这些断言场景均非 CALL，不会产出多结果集——留作显式不可达分支。
            RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
        };
        for batch in batches {
            let schema = batch.schema();
            let name_i = schema.fields().iter().position(|f| f.name() == "column_name").unwrap();
            let null_i = schema.fields().iter().position(|f| f.name() == "is_nullable").unwrap();
            let names_a = batch.column(name_i).as_any().downcast_ref::<StringArray>().unwrap();
            let nulls_a = batch.column(null_i).as_any().downcast_ref::<StringArray>().unwrap();
            for i in 0..names_a.len() {
                nullable_by_col.push((names_a.value(i).to_string(), nulls_a.value(i).to_string()));
            }
        }
    }
    let pk_nullable = nullable_by_col.iter().find(|(c, _)| c == "id").map(|(_, n)| n.as_str());
    assert_eq!(pk_nullable, Some("NO"), "主键列 is_nullable 必须为 NO: {nullable_by_col:?}");
}

#[tokio::test]
async fn g06_tables_view_lists_pks_tables() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    let result = router
        .execute("SELECT table_name FROM information_schema.tables WHERE table_schema = 'public'")
        .await
        .expect("information_schema.tables 必须可查");
    let names = col_strings(&result, "table_name");
    assert!(names.contains(&"t_emp".to_string()), "t_emp 必须在 tables 视图: {names:?}");
    assert!(names.contains(&"t_dept".to_string()), "t_dept 必须在 tables 视图: {names:?}");
}

// ────────────────── 系统列不暴露（与 SELECT * 口径一致）──────────────────

#[tokio::test]
async fn g06_columns_exclude_system_columns() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router.execute("CREATE TABLE t_sys (a INTEGER)").await.expect("create");
    // INSERT 走 RBAC：用 super_admin 上下文（与 cost_routing_tests 同口径）
    crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("g06")),
        async {
            router.execute("INSERT INTO t_sys (a) VALUES (1)").await.expect("insert")
        },
    )
    .await;
    router.execute("SELECT * FROM t_sys").await.expect("scan");

    let result = router
        .execute(
            "SELECT column_name FROM information_schema.columns WHERE table_name = 't_sys'",
        )
        .await
        .expect("columns 查询");
    let names = col_strings(&result, "column_name");
    assert!(names.contains(&"a".to_string()), "用户列可见: {names:?}");
    assert!(
        !names.iter().any(|n| n.starts_with("_pks_")),
        "系统列（_pks_*）不得暴露给 ORM 探查: {names:?}"
    );
}

// ────────────────── JOIN 组合查询（ORM 迁移工具常见形态）──────────────────

#[tokio::test]
async fn g06_join_columns_with_constraints() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    // SQLAlchemy inspector 常用：列 × 约束 join
    let result = router
        .execute(
            "SELECT tc.constraint_name, kcu.column_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.key_column_usage kcu \
               ON tc.constraint_name = kcu.constraint_name \
              AND tc.table_name = kcu.table_name \
             WHERE tc.table_name = 't_emp' AND tc.constraint_type = 'UNIQUE'",
        )
        .await
        .expect("约束 join 查询必须可执行");
    let cols = col_strings(&result, "column_name");
    assert!(cols.contains(&"email".to_string()), "UNIQUE 约束 join 应返回 email 列: {cols:?}");
}

// ────────────────── 空 catalog / 无关表过滤 ──────────────────

#[tokio::test]
async fn g06_constraints_empty_for_table_without() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router.execute("CREATE TABLE t_plain (a INTEGER, b INTEGER)").await.expect("create");
    router.execute("SELECT * FROM t_plain").await.expect("scan");

    let result = router
        .execute(
            "SELECT constraint_name FROM information_schema.table_constraints WHERE table_name = 't_plain'",
        )
        .await
        .expect("table_constraints 可查");
    let names = col_strings(&result, "constraint_name");
    assert!(names.is_empty(), "无约束表不应有条目: {names:?}");
}

#[tokio::test]
async fn g06_schemata_and_views_still_work() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    setup_catalog(&router).await;

    // BATCH-26 既有面：schemata 可查且含 public
    let result = router
        .execute("SELECT schema_name FROM information_schema.schemata")
        .await
        .expect("schemata 可查");
    let schemas = col_strings(&result, "schema_name");
    assert!(schemas.iter().any(|s| s == "public"), "public schema 必须可见: {schemas:?}");

    // 视图定义（持久化视图重注册后可见）
    router.execute("CREATE VIEW v_emp AS SELECT id, email FROM t_emp").await.expect("create view");
    let result = router
        .execute("SELECT table_name FROM information_schema.views")
        .await
        .expect("views 可查");
    let views = col_strings(&result, "table_name");
    assert!(views.contains(&"v_emp".to_string()), "视图必须在 views 视图: {views:?}");
}
