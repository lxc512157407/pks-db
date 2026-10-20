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

// ────────────────── 批 B：视图可更新性 + pg_timezone（updatable_views.slt 矿） ──────────────────

/// 表级三列：简单视图（含表达式投影）YES，复杂形态视图 NO。
#[tokio::test]
async fn batch_b_views_updatable_columns() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE base_t (a INTEGER PRIMARY KEY, b VARCHAR(32))")
        .await
        .expect("create base");
    // rw：单基表裸列（PG 同款：表达式列不否决表级）
    router
        .execute("CREATE VIEW rw_v15 AS SELECT a, upper(b) FROM base_t")
        .await
        .expect("create rw");
    // rw：重复列（别名裸列）
    router
        .execute("CREATE VIEW rw_v16 AS SELECT a, b, a AS aa FROM base_t")
        .await
        .expect("create rw16");
    // ro 族：DISTINCT / GROUP BY / LIMIT / UNION / WITH / 无 FROM / 双基表 / 子查询
    router.execute("CREATE VIEW ro_v1 AS SELECT DISTINCT a FROM base_t").await.expect("ro1");
    router.execute("CREATE VIEW ro_v2 AS SELECT a FROM base_t GROUP BY a").await.expect("ro2");
    router.execute("CREATE VIEW ro_v3 AS SELECT a FROM base_t LIMIT 1").await.expect("ro3");
    router.execute("CREATE VIEW ro_v4 AS SELECT a FROM base_t UNION SELECT -a FROM base_t").await.expect("ro4");
    router.execute("CREATE VIEW ro_v5 AS WITH t AS (SELECT a FROM base_t) SELECT * FROM t").await.expect("ro5");
    router.execute("CREATE VIEW ro_v6 AS SELECT 1 AS one").await.expect("ro6");
    router.execute("CREATE VIEW ro_v7 AS SELECT x.a, y.b FROM base_t x, base_t y").await.expect("ro7");
    router.execute("CREATE VIEW ro_v8 AS SELECT * FROM (SELECT a FROM base_t) sub").await.expect("ro8");

    let result = router
        .execute(
            "SELECT table_name, is_updatable, is_insertable_into, is_trigger_updatable \
             FROM information_schema.views ORDER BY table_name",
        )
        .await
        .expect("views 可查");
    let names = col_strings(&result, "table_name");
    let upds = col_strings(&result, "is_updatable");
    let ins = col_strings(&result, "is_insertable_into");
    let upd_of = |n: &str| -> String {
        names
            .iter()
            .position(|x| x == n)
            .map(|i| upds[i].clone())
            .unwrap_or_else(|| panic!("视图 {n} 不在结果: {names:?}"))
    };
    assert_eq!(upd_of("rw_v15"), "YES", "表达式列不否决表级可更新（PG 同款）");
    assert_eq!(upd_of("rw_v16"), "YES", "重复/别名列不否决表级");
    for n in ["ro_v1", "ro_v2", "ro_v3", "ro_v4", "ro_v5", "ro_v6", "ro_v7", "ro_v8"] {
        assert_eq!(upd_of(n), "NO", "{n} 复杂形态必须 NO");
    }
    // is_insertable_into 与 is_updatable 同值（无独立 INSERT-only 通道）
    let ins_idx = names.iter().position(|x| x == "rw_v15").unwrap();
    assert_eq!(ins[ins_idx], "YES");
    let ins_idx = names.iter().position(|x| x == "ro_v1").unwrap();
    assert_eq!(ins[ins_idx], "NO");
    // is_trigger_updatable 恒 NO
    let trig = col_strings(&result, "is_trigger_updatable");
    assert!(trig.iter().all(|v| v == "NO"), "无触发器可更新通道，恒 NO: {trig:?}");
}

/// 列级：裸基表列 YES，表达式列 NO；实表恒 YES。
#[tokio::test]
async fn batch_b_columns_updatable_flag() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE base_c (a INTEGER PRIMARY KEY, b VARCHAR(32))")
        .await
        .expect("create base");
    router
        .execute("CREATE VIEW v_mix AS SELECT a, upper(b) AS ub FROM base_c")
        .await
        .expect("create view");

    let result = router
        .execute(
            "SELECT table_name, column_name, is_updatable FROM information_schema.columns \
             WHERE table_name IN ('base_c', 'v_mix') ORDER BY table_name, ordinal_position",
        )
        .await
        .expect("columns 可查");
    let cols: Vec<(String, String)> = {
        let tables = col_strings(&result, "table_name");
        let columns = col_strings(&result, "column_name");
        let upds = col_strings(&result, "is_updatable");
        tables
            .into_iter()
            .zip(columns)
            .zip(upds)
            .map(|((t, c), u)| (format!("{t}.{c}"), u))
            .collect()
    };
    let flag = |k: &str| -> String {
        cols.iter()
            .find(|(kk, _)| kk == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("列 {k} 不在结果: {cols:?}"))
    };
    assert_eq!(flag("base_c.a"), "YES", "实表恒 YES");
    assert_eq!(flag("base_c.b"), "YES", "实表恒 YES");
    assert_eq!(flag("v_mix.a"), "YES", "视图裸基表列 YES");
    assert_eq!(flag("v_mix.ub"), "NO", "表达式列 NO（PG 同款）");
}

/// pg_timezone_names/abbrevs：distinct utc_offset >= 24（sysviews.slt 断言口径）。
#[tokio::test]
async fn batch_b_pg_timezone_offsets() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    for t in ["pg_timezone_names", "pg_timezone_abbrevs"] {
        let result = router
            .execute(&format!(
                "SELECT CASE WHEN count(DISTINCT utc_offset) >= 24 THEN 'true' ELSE 'false' END \
                 AS ok FROM {t}"
            ))
            .await
            .unwrap_or_else(|e| panic!("{t} 必须可查: {e}"));
        let ok = col_strings(&result, "ok");
        assert_eq!(ok.first().map(String::as_str), Some("true"), "{t} distinct utc_offset >= 24");
    }
}

/// 批 B 续刀：tables.is_insertable_into（基表 YES / 复杂视图 NO / 可更新视图 YES）
/// + 运行时目录表（pg_settings/pg_config/pg_locks/pg_stat_slru/pg_stat_wal/
/// pg_backend_memory_contexts/pg_hba_file_rules/pg_ident_file_mappings）。
#[tokio::test]
async fn batch_b_tables_insertable_and_runtime_catalogs() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE base_i (a INTEGER PRIMARY KEY, b VARCHAR(32))")
        .await
        .expect("create base");
    router
        .execute("CREATE VIEW v_simple_i AS SELECT a FROM base_i")
        .await
        .expect("create simple view");
    router
        .execute("CREATE VIEW v_complex_i AS SELECT DISTINCT a FROM base_i")
        .await
        .expect("create complex view");

    // tables.is_insertable_into：基表 YES、简单视图 YES、复杂视图 NO
    let r = router
        .execute(
            "SELECT table_name, is_insertable_into FROM information_schema.tables \
             WHERE table_name IN ('base_i', 'v_simple_i', 'v_complex_i') \
             ORDER BY table_name",
        )
        .await
        .expect("tables.is_insertable_into 必须可查");
    let names = col_strings(&r, "table_name");
    let flags = col_strings(&r, "is_insertable_into");
    let flag = |n: &str| -> String {
        names
            .iter()
            .position(|x| x == n)
            .map(|i| flags[i].clone())
            .unwrap_or_else(|| panic!("表 {n} 不在结果: {names:?}"))
    };
    assert_eq!(flag("base_i"), "YES", "基表可插入");
    assert_eq!(flag("v_simple_i"), "YES", "简单视图可插入（自动可更新）");
    assert_eq!(flag("v_complex_i"), "NO", "DISTINCT 视图不可插入");

    // 运行时目录表：pg_settings 的 enable_* 逐键、pg_config >20 行、
    // pg_locks/pg_stat_slru >0 行、pg_stat_wal =1 行、memory_contexts level=0 单行、
    // hba/ident 的 error 列为 NULL。
    for (sql, want) in [
        ("SELECT count(*) FROM pg_settings WHERE name LIKE 'enable%'", "21"),
        ("SELECT count(*) FROM pg_config", "25"),
        ("SELECT count(*) FROM pg_locks", "1"),
        ("SELECT count(*) FROM pg_stat_slru", "10"),
        ("SELECT count(*) FROM pg_stat_wal", "1"),
        (
            "SELECT count(*) FROM pg_backend_memory_contexts WHERE level = 0",
            "1",
        ),
        (
            "SELECT count(*) FROM pg_hba_file_rules WHERE error IS NOT NULL",
            "0",
        ),
        (
            "SELECT count(*) FROM pg_ident_file_mappings WHERE error IS NOT NULL",
            "0",
        ),
    ] {
        let res = router
            .execute(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql} 必须可执行: {e}"));
        // count(*) 返回 UInt64/Int64——按首列取数（不依赖 StringArray）
        let got = {
            let batches = match &res {
                RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b,
                RouteResult::Dsqp(resp) => {
                    panic!("期望 DataFusion 路径，实际 DSQP: {:?}", resp.data.len())
                }
                RouteResult::Multi(_) => unreachable!("multi-result-set 仅由 CALL 产出"),
            };
            let mut v = Vec::new();
            if let Some(batch) = batches.first() {
                let col = batch.column(0);
                use datafusion::arrow::array::{
                    as_primitive_array, Int64Array, StringArray, UInt64Array,
                };
                if let Some(arr) = col.as_any().downcast_ref::<UInt64Array>() {
                    v.push(arr.value(0).to_string());
                } else if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
                    v.push(arr.value(0).to_string());
                } else if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
                    v.push(arr.value(0).to_string());
                } else {
                    let _ = as_primitive_array::<datafusion::arrow::datatypes::Int64Type>;
                }
            }
            v.pop().unwrap_or_default()
        };
        assert_eq!(got, want, "{sql} 期望 {want}");
    }
}
