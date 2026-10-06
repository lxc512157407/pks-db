//! SQL 兼容插件（基于 sqlparser-rs）
//!
//! 功能：将 SQL 查询转译为 DSQP 操作，让 PKS-DB 兼容 40 年 SQL 存量市场。
//!
//! 架构：
//!   - HTTP POST /sql 端点（复用现有HTTP服务）
//!   - sqlparser-rs 解析 SQL（支持 14+ 方言）
//!   - SQL AST → DsqpRequest 转译
//!   - 调用现有 DSQP 执行层（零重复造轮子）
//!
//! 使用方式：
//!   - 启用 feature: `sql-compat`
//!   - POST /sql: {"sql": "SELECT * FROM users WHERE age > 18"}
//!   - 自动转译为: DsqpRequest { operation: Query, table: "users", filters: {...} }

// Plan34 别名区：域内文件 root 时代 crate:: 路径零改动
// engine → pks_engine（PksDb 执行入口）
pub use pks_engine as engine;
// protocol → pks_protocol
pub use pks_protocol as protocol;
// error/entity → pks_common
pub use pks_common::error;
pub use pks_common::entity;
// sql_compat 自指（域内 crate::sql_compat::parser 路径）。
// 门对齐 root 时代语义：src/lib.rs 挂载点整模块 #[cfg(feature = "sql-compat")]。
pub mod sql_compat {
    #[cfg(feature = "sql-compat")]
    pub use crate::parser;
    #[cfg(feature = "sql-compat")]
    pub use crate::translator;
    #[cfg(all(feature = "sql-compat", feature = "datafusion-integration"))]
    pub use crate::functions;
#[cfg(feature = "datafusion-integration")]
    pub use crate::date_functions;
    pub use crate::decimal_functions;
    #[cfg(feature = "sql-compat")]
    pub use crate::spatial_functions;
    #[cfg(feature = "sql-compat")]
    pub use crate::translator_filters;
    #[cfg(feature = "datafusion-integration")]
    pub use crate::array_enum_uuid_functions;
    #[cfg(feature = "datafusion-integration")]
    pub use crate::jsonb_functions;
}

#[cfg(feature = "sql-compat")]
use crate::engine::PksDb;
use serde::{Deserialize, Serialize};
#[cfg(feature = "sql-compat")]
use sqlparser::ast::{Expr, ObjectName, Statement};

/// 从 ObjectName 提取字符串表名/列名（从 translator.rs 复制）
#[cfg(feature = "sql-compat")]
fn extract_object_name(obj_name: &ObjectName) -> String {
    obj_name
        .0
        .iter()
        .map(|part| match part {
            sqlparser::ast::ObjectNamePart::Identifier(ident) => ident.value.as_str(),
            _ => "",
        })
        .collect::<Vec<&str>>()
        .join(".")
}

/// SQL 查询请求
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SqlRequest {
    pub sql: String,
    /// 跨请求 SQL 事务：None=自动提交（每请求独立 context），
    /// Some(id)=继续指定事务（从 TxnSessionRegistry 取专属 context）。
    ///
    /// BEGIN 时不传（服务端生成新 txn_id 并返回），BEGIN 之后的所有语句都要带上返回的 txn_id，
    /// 直到 COMMIT/ROLLBACK。
    #[serde(default)]
    pub transaction_id: Option<String>,
}

/// SQL 查询响应
#[derive(Debug, Clone, Serialize)]
pub struct SqlResponse {
    pub success: bool,
    pub rows: Vec<serde_json::Value>,
    pub message: Option<String>,
    pub execution_time_us: Option<u64>,
}

impl SqlResponse {
    /// 成功响应
    pub fn success(rows: Vec<serde_json::Value>) -> Self {
        Self {
            success: true,
            rows,
            message: None,
            execution_time_us: None,
        }
    }

    /// 错误响应
    pub fn error(message: String) -> Self {
        Self {
            success: false,
            rows: vec![],
            message: Some(message),
            execution_time_us: None,
        }
    }
}

#[cfg(feature = "sql-compat")]
mod lib_impl;
#[cfg(feature = "sql-compat")]
pub use lib_impl::plugin::*;
#[cfg(all(test, feature = "sql-compat"))]
pub(crate) use lib_impl::ddl::{extract_column_name, extract_column_name_from_order_by};

pub mod array_enum_uuid_functions;
#[cfg(feature = "datafusion-integration")]
pub mod jsonb_functions;
#[cfg(feature = "datafusion-integration")]
pub mod date_functions;
pub mod decimal_functions;
#[cfg(all(feature = "sql-compat", feature = "datafusion-integration"))]
pub mod functions;
#[cfg(all(feature = "sql-compat", feature = "datafusion-integration"))]
pub mod math_functions;
// handler（/api/sql HTTP 入口胶水）已挪 mcp/sql_http_handler.rs（#9 破环：
// 它消费 PksSqlRouter/TxnSessionRegistry 是本域→datafusion 反向边唯一实体）。
#[cfg(feature = "sql-compat")]
pub mod parser;
#[cfg(feature = "sql-compat")]
pub mod spatial_functions;
#[cfg(feature = "sql-compat")]
pub mod translator;
#[cfg(feature = "sql-compat")]
pub mod translator_filters;
// pub mod ddl; // ❌ 删除：DDL 应该路由到 DataFusion，不在 PKS-DB 层实现

// ══ plan41 #19 第 12 轮 mutants 热区补测（lib.rs 37 missed：handle_ddl 22 + SqlResponse 2 + extract_* 5）══
#[cfg(all(test, feature = "sql-compat"))]
mod tests {
    use super::*;

    #[test]
    fn test_sql_response_success_shape() {
        let r = SqlResponse::success(vec![serde_json::json!({"a": 1})]);
        assert!(r.success);
        assert_eq!(r.rows, vec![serde_json::json!({"a": 1})]);
        assert!(r.message.is_none());
        assert!(r.execution_time_us.is_none());
    }

    #[test]
    fn test_sql_response_error_shape() {
        let r = SqlResponse::error("boom".to_string());
        assert!(!r.success);
        assert!(r.rows.is_empty());
        assert_eq!(r.message.as_deref(), Some("boom"));
        assert!(r.execution_time_us.is_none());
    }

    /// 私有 extract_object_name：限定名 join "."（杀 String::new/xyzzy 变异）
    #[test]
    fn test_lib_extract_object_name() {
        let stmt = parser::parse_sql("SELECT * FROM db.public.users").unwrap().remove(0);
        let Statement::Query(q) = stmt else { panic!("expected query") };
        let sqlparser::ast::SetExpr::Select(sel) = &*q.body else {
            panic!("expected select");
        };
        let sqlparser::ast::TableFactor::Table { name, .. } = &sel.from[0].relation else {
            panic!("expected table factor");
        };
        assert_eq!(extract_object_name(name), "db.public.users");
    }

    #[test]
    fn test_lib_extract_column_name_shapes() {
        let q = |sql: &str| -> Expr {
            let stmts = parser::parse_sql(sql).unwrap();
            let Statement::Query(q) = stmts.into_iter().next().unwrap() else {
                panic!("expected query");
            };
            let sqlparser::ast::SetExpr::Select(sel) = &*q.body else {
                panic!("expected select");
            };
            match &sel.projection[0] {
                sqlparser::ast::SelectItem::UnnamedExpr(e) => e.clone(),
                _ => panic!("expected unnamed"),
            }
        };
        // 限定列 → join "."
        assert_eq!(
            extract_column_name(&q("SELECT t.age FROM t")),
            "t.age"
        );
        // 非标识符（函数）→ 空串
        assert_eq!(extract_column_name(&q("SELECT COUNT(*) FROM t")), "");
    }

    /// 私有 extract_column_name_from_order_by（杀 String::new/xyzzy 变异）
    #[test]
    fn test_lib_extract_column_name_from_order_by() {
        let stmts = parser::parse_sql("SELECT * FROM t ORDER BY age DESC").unwrap();
        let Statement::Query(q) = stmts.into_iter().next().unwrap() else {
            panic!("expected query");
        };
        let ob = q.order_by.as_ref().expect("order by");
        let sqlparser::ast::OrderByKind::Expressions(exprs) = &ob.kind else {
            panic!("expected expressions");
        };
        assert_eq!(extract_column_name_from_order_by(&exprs[0]), "age");
    }

    /// DDL 全链路（handle_ddl_statement 22 存活大户）：内存库 + 超管 scope + block_on。
    /// RBAC fail-closed 后匿名仅 Select，DDL/写必须 super_admin。
    #[cfg(feature = "datafusion-integration")]
    mod ddl {
        use super::super::*;
        use crate::engine::PksDbBuilder;
        use pks_auth::principal_context::scope_with_auth_sync;
        use pks_auth::Principal;

        fn plugin() -> SqlCompatPlugin {
            let db = PksDbBuilder::memory().build().expect("build memory db");
            SqlCompatPlugin::new(std::sync::Arc::new(db))
        }

        fn run(plugin: &SqlCompatPlugin, sql: &str) -> SqlResponse {
            let rt = tokio::runtime::Runtime::new().expect("tokio rt");
            scope_with_auth_sync(Some(Principal::super_admin("mutants-test")), None, || {
                rt.block_on(plugin.execute(sql))
            })
        }

        #[test]
        fn test_create_table_with_constraints_and_drop_cycle() {
            let p = plugin();
            // CREATE TABLE：NOT NULL / PRIMARY KEY / DEFAULT 三类约束解析
            let r = run(
                &p,
                "CREATE TABLE mt (id INT NOT NULL PRIMARY KEY, name VARCHAR(20) DEFAULT 'x', age INT)",
            );
            assert!(r.success, "create failed: {:?}", r.message);
            assert!(
                r.message.as_deref().unwrap().contains("executed successfully"),
                "actual: {:?}",
                r.message
            );
            assert!(
                !r.message.as_deref().unwrap().contains("no primary key"),
                "pk_set 变异泄漏: {:?}",
                r.message
            );
            // entity_graph 注册 + 约束落位
            let stmts = parser::parse_sql("SELECT * FROM mt").unwrap();
            let _ = stmts; // （表已在 graph，下面走 plugin schema 路径验证）
            let db = std::sync::Arc::new(
                PksDbBuilder::memory().build().unwrap(),
            );
            let _ = db; // 上面 plugin 内 db 不可直达，改由 DROP 往返验证表存在

            // DROP 已存在的表 → success（真删）
            let r = run(&p, "DROP TABLE mt");
            assert!(r.success, "drop failed: {:?}", r.message);
            // DROP 不存在的表（无 IF EXISTS）→ failed
            let r = run(&p, "DROP TABLE mt");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("DROP TABLE failed"));
            // DROP IF EXISTS 不存在 → 静默 success
            let r = run(&p, "DROP TABLE IF EXISTS mt");
            assert!(r.success, "if-exists failed: {:?}", r.message);
        }

        #[test]
        fn test_create_table_no_pk_message_and_recreate_refused() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE nopk (a INT)");
            assert!(r.success);
            assert!(
                r.message.as_deref().unwrap().contains("no primary key defined"),
                "actual: {:?}",
                r.message
            );
            // 重建同名表：内核 create_table 拒绝覆盖（lib.rs 注释"幂等"与内核
            // 实际行为脱节——按实际行为断言，杀 create_table Err 分支）
            let r = run(&p, "CREATE TABLE nopk (a INT)");
            assert!(!r.success, "recreate should be refused");
            assert!(
                r.message.as_deref().unwrap().contains("already exists"),
                "actual: {:?}",
                r.message
            );
        }

        #[test]
        fn test_create_table_empty_columns_rejected() {
            let p = plugin();
            // PG 方言拒绝空列 → MySQL fallback 解析成功 → columns 空 → is_empty 分支
            let r = run(&p, "CREATE TABLE empty_t ()");
            assert!(!r.success);
            assert!(
                r.message.as_deref().unwrap().contains("at least one column"),
                "actual: {:?}",
                r.message
            );
        }

        #[test]
        fn test_create_table_unmapped_type_rejected() {
            let p = plugin();
            // 未映射类型 → CREATE 拒绝。原用 INTERVAL 验证，plan54 D11①
            // （2026-09-22）已映射原生 Interval 变体——换 TSVECTOR（PG 全文
            // 检索，显式拒绝名单）继续锚定"未映射=建表响亮报错"契约
            let r = run(&p, "CREATE TABLE badty (c TSVECTOR)");
            assert!(!r.success);
            assert!(
                r.message.as_deref().unwrap().contains("type parsing failed"),
                "actual: {:?}",
                r.message
            );
        }

        #[test]
        fn test_honest_failures_index_truncate_alter() {
            let p = plugin();
            // CREATE INDEX：诚实化 success:false
            let r = run(&p, "CREATE INDEX idx ON mt (a)");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("CREATE INDEX not yet supported"));
            // TRUNCATE：诚实化 success:false
            let r = run(&p, "TRUNCATE TABLE mt");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("TRUNCATE TABLE not yet supported"));
            // ALTER TABLE：诚实化 success:false（消息自 6fe05c8d 起更正为
            // "is not handled by the sql-compat translation layer"——拒绝是
            // 翻译面范围决策，非内核能力缺失，Plan52 轻量子集经 router 路径可达）
            let r = run(&p, "ALTER TABLE mt ADD COLUMN c INT");
            assert!(!r.success);
            assert!(r
                .message
                .as_deref()
                .unwrap()
                .contains("ALTER TABLE is not handled by the sql-compat translation layer"));
        }

        #[test]
        fn test_drop_non_table_object_falls_to_generic_ddl() {
            let p = plugin();
            // DROP INDEX：translate 返回 DDL marker 但 Drop 分支只匹配 Table → 落 _ 兜底
            let r = run(&p, "DROP INDEX some_idx");
            assert!(!r.success);
            assert!(
                r.message
                    .as_deref()
                    .unwrap()
                    .contains("not yet supported for execution"),
                "actual: {:?}",
                r.message
            );
        }

        #[test]
        fn test_execute_guards_parse_multi_and_translation_fail() {
            let p = plugin();
            // 解析失败
            let r = run(&p, "SELEC * FROM");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("SQL parsing failed"));
            // 多语句
            let r = run(&p, "SELECT 1; SELECT 2");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("single-statement"));
            // 翻译失败（UPDATE 无 WHERE，非 DDL marker）
            let r = run(&p, "UPDATE t SET a = 1");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("SQL translation failed"));
        }

        #[test]
        fn test_describe_show_tables_not_routed_to_ddl() {
            let p = plugin();
            // DESCRIBE / SHOW TABLES 不产生 DDL_STATEMENT marker → execute 的
            // translation 失败分支（Step 3 非 marker → SqlResponse::error）
            let r = run(&p, "DESCRIBE dt");
            assert!(!r.success);
            assert!(
                r.message.as_deref().unwrap().contains("SQL translation failed"),
                "actual: {:?}",
                r.message
            );
            let r = run(&p, "show tables");
            assert!(!r.success);
            assert!(
                r.message.as_deref().unwrap().contains("SQL translation failed"),
                "actual: {:?}",
                r.message
            );
        }
    }
}