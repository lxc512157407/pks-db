//! PITR SQL 集成测试（Phase 3-A+: `SELECT ... FOR SYSTEM_TIME AS OF <lsn>`）
//!
//! 验证 WAL 回放 → 历史快照重建 → DSQP/SQL 查询的完整链路。
//! 覆盖：
//! 1. pitr_scan_as_of 存储层方法（PaxBackend + WAL）
//! 2. DataFusion 原生解析：PksDialect 把 `FOR SYSTEM_TIME AS OF <lsn>` 解析进
//!    `TableFactor::Table.version`，无需文本预处理
//! 3. extract_pitr_version 从 AST 提取 (table, lsn)
//! 4. AS OF LSN 语义：返回指定 LSN 时刻的状态（不含后续变更）

use std::collections::HashMap;

use pks_db::entity::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::pax_backend::PaxBackend;
use serde_json::json;

/// 辅助：构造测试用 PaxBackend（带 WAL）+ 建表
fn make_pax_with_table(dir: &std::path::Path, table: &str) -> PaxBackend {
    let pax = PaxBackend::new_with_wal(dir).expect("new_with_wal failed");
    let entity = EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    pax.create_table(&entity).expect("create_table");
    pax
}

fn json_fields(pairs: &[(&str, serde_json::Value)]) -> HashMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ─── 存储层测试：pitr_scan_as_of ────────────────────────────────────────────

#[test]
fn test_pitr_scan_as_of_returns_old_state() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pax = make_pax_with_table(tmp.path(), "users");

    // 插入前记录 LSN 计数器值（insert 的 WAL 条目将分到此 LSN）
    let lsn_insert = pax.wal_current_lsn();

    // 插入 age=30（此 insert 的 WAL entry.lsn = lsn_insert）
    pax.insert(
        "users",
        1,
        json_fields(&[("name", json!("Alice")), ("age", json!(30))]),
    )
    .expect("insert");

    // 更新 age → 31（update 的 WAL entry.lsn = lsn_insert + 1）
    pax.update(
        "users",
        1,
        json_fields(&[("name", json!("Alice")), ("age", json!(31))]),
    )
    .expect("update");

    // PITR 回放到 insert 的 LSN：只含 insert，不含 update → age=30
    let rows = pax
        .pitr_scan_as_of("users", lsn_insert)
        .expect("pitr");
    assert_eq!(rows.len(), 1, "应返回 1 行");
    let row = &rows[0];
    let age = row.get("age").expect("age 字段存在");
    assert_eq!(
        age.to_json_value(),
        json!(30),
        "AS OF insert LSN 应看到旧值 age=30（不含 update）"
    );

    // 当前态应看到 age=31
    let current = pax.scan("users").expect("scan");
    assert_eq!(current.len(), 1);
    let cur_age = current[0].get("age").expect("age");
    assert_eq!(cur_age.to_json_value(), json!(31), "当前态应为 age=31");
}

#[test]
fn test_pitr_scan_as_of_excludes_future_deletes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pax = make_pax_with_table(tmp.path(), "products");

    // 插入 3 条
    for i in 1..=3 {
        pax.insert(
            "products",
            i,
            json_fields(&[("name", json!(format!("item{i}")))]),
        )
        .expect("insert");
    }
    // wal_current_lsn 返回下一个待分配的 LSN，最后一条 insert 的 LSN = 当前值 - 1
    let lsn_last_insert = pax.wal_current_lsn() - 1;

    // 删除 key=2
    pax.delete("products", 2).expect("delete");

    // PITR 回放到最后一条 insert（含），不含 delete：应看到 3 行
    let rows = pax
        .pitr_scan_as_of("products", lsn_last_insert)
        .expect("pitr");
    assert_eq!(
        rows.len(),
        3,
        "AS OF 删除前应看到 3 行（key=2 尚未删除）"
    );

    // 当前态应只有 2 行
    let current = pax.scan("products").expect("scan");
    assert_eq!(current.len(), 2, "当前态应只有 2 行");
}

#[test]
fn test_pitr_scan_as_of_empty_wal_returns_empty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pax = make_pax_with_table(tmp.path(), "empty");

    // WAL 启用但无数据文件 → 应返回空 Vec（不报错）
    let rows = pax.pitr_scan_as_of("nonexistent", 999).expect("pitr");
    assert!(rows.is_empty(), "空 WAL 应返回空");
}

#[test]
fn test_pitr_scan_as_of_memory_backend_errors() {
    // 内存模式（无 WAL）应返回 Err
    let pax = PaxBackend::new();
    let result = pax.pitr_scan_as_of("any", 1);
    assert!(result.is_err(), "内存模式（无 WAL）应返回 Err");
}

// ─── DataFusion 原生解析测试：PksDialect + extract_pitr_version ─────────────
//
// PksDialect override supports_table_versioning → sqlparser 把
// `FOR SYSTEM_TIME AS OF <n>` / `VERSION AS OF <n>` 原生解析进
// TableFactor::Table.version；extract_pitr_version 提取 (table, lsn)。
// 不做任何文本预处理——这是用户明确要求用 DataFusion/sqlparser 原生机制而非造轮子。
//
// 门控说明：parse_sql/PksDialect 在 sql-compat，extract_pitr_version 在
// datafusion::router_utils（门控 datafusion-integration）。datafusion-integration
// 传递依赖 sql-compat，故本模块门控 datafusion-integration 即两者皆可用。

#[cfg(feature = "datafusion-integration")]
mod sql_tests {
    use pks_db::datafusion::router_utils::extract_pitr_version;
    use pks_db::sql_compat::parser::parse_sql;

    /// 取首个 Statement（断言是单条且解析成功）。
    fn first_stmt(sql: &str) -> sqlparser::ast::Statement {
        let stmts = parse_sql(sql).expect("parse_sql 应成功");
        assert_eq!(stmts.len(), 1, "期望单条语句: {sql}");
        stmts.into_iter().next().unwrap()
    }

    #[test]
    fn pks_dialect_parses_for_system_time_without_error() {
        // PksDialect 必须把 FOR SYSTEM_TIME AS OF 解析成功（PG 方言默认
        // supports_table_versioning=false 会报语法错误）。这是 DataFusion
        // 原生路径的前提：sqlparser 能吃下这个子句。
        let stmts = parse_sql("SELECT * FROM users FOR SYSTEM_TIME AS OF 1234");
        assert!(stmts.is_ok(), "PksDialect 应解析 FOR SYSTEM_TIME AS OF");
        assert_eq!(stmts.unwrap().len(), 1);
    }

    #[test]
    fn extract_pitr_version_basic() {
        let stmt = first_stmt("SELECT * FROM users FOR SYSTEM_TIME AS OF 1234");
        let (table, lsn) = extract_pitr_version(&stmt).expect("应提取出 (table, lsn)");
        assert_eq!(table, "users");
        assert_eq!(lsn, 1234);
    }

    #[test]
    fn extract_pitr_version_preserves_where() {
        // WHERE 子句由 translator 处理，extract_pitr_version 只关心 version
        let stmt = first_stmt("SELECT * FROM users FOR SYSTEM_TIME AS OF 500 WHERE age > 20");
        let (table, lsn) = extract_pitr_version(&stmt).expect("应提取出 (table, lsn)");
        assert_eq!(table, "users");
        assert_eq!(lsn, 500);
    }

    #[test]
    fn extract_pitr_version_version_as_of_databricks() {
        // Databricks 语法 VERSION AS OF <n> 也应被识别
        let stmt = first_stmt("SELECT * FROM t VERSION AS OF 99");
        let (table, lsn) = extract_pitr_version(&stmt).expect("VERSION AS OF 也应被提取");
        assert_eq!(table, "t");
        assert_eq!(lsn, 99);
    }

    #[test]
    fn extract_pitr_version_no_clause_returns_none() {
        // 无 FOR SYSTEM_TIME 子句 → None
        let stmt = first_stmt("SELECT * FROM users WHERE age > 20");
        assert!(extract_pitr_version(&stmt).is_none());
    }

    #[test]
    fn extract_pitr_version_non_select_returns_none() {
        // 非 SELECT 语句 → None
        let stmt = first_stmt("INSERT INTO users VALUES (1)");
        assert!(extract_pitr_version(&stmt).is_none());
    }
}
