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
    /// plan62 F-03 UPDATE 语义对齐件：0 行命中 no-op 判定 + 赋值列存在性校验
    /// （四 SQL 消费面共用单点，防口径漂移）。
    #[cfg(feature = "sql-compat")]
    pub use crate::lib_impl::update_semantics;
    /// C-2（2026-10-21）：PG 索引访问方法 → PKS using 值的单一映射实现
    /// （DSQP native 与 DataFusion router 两通道共用，防口径漂移）。
    #[cfg(feature = "sql-compat")]
    pub use crate::lib_impl::ddl;
    #[cfg(feature = "datafusion-integration")]
    pub use crate::array_enum_uuid_functions;
    #[cfg(feature = "datafusion-integration")]
    pub use crate::jsonb_functions;
    #[cfg(feature = "datafusion-integration")]
    pub use crate::vector_sql_functions;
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
    /// 多语句批处理（G-03）：逐条结果列表。单语句请求为 `None`，保持向后兼容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<Vec<SqlResponse>>,
}

impl SqlResponse {
    /// 成功响应
    pub fn success(rows: Vec<serde_json::Value>) -> Self {
        Self {
            success: true,
            rows,
            message: None,
            execution_time_us: None,
            batch: None,
        }
    }

    /// 错误响应
    pub fn error(message: String) -> Self {
        Self {
            success: false,
            rows: vec![],
            message: Some(message),
            execution_time_us: None,
            batch: None,
        }
    }
}

#[cfg(feature = "sql-compat")]
mod lib_impl;
#[cfg(feature = "sql-compat")]
pub use lib_impl::plugin::*;
/// plan62 F-03 UPDATE 语义对齐件（跨 crate 消费面：pks-datafusion/pks-pgwire/
/// pks-mywire 的 0 行命中翻转 + 赋值列校验共用单点）。crate root 层 re-export——
/// 消费方 `use pks_sql_compat as sql_compat` 别名解析到 crate root，内部
/// `pub mod sql_compat` 命名空间对它们不可见（2026-10-10 E0433 实锤）。
#[cfg(feature = "sql-compat")]
pub use lib_impl::update_semantics;
/// C-2（2026-10-21）：PG 索引访问方法 → PKS using 值的单一映射实现（跨 crate
/// 消费面：pks-datafusion router 复用——crate root 层 re-export，同上 E0433 教训）。
#[cfg(feature = "sql-compat")]
pub use lib_impl::ddl;
#[cfg(all(test, feature = "sql-compat"))]
pub(crate) use lib_impl::ddl::{extract_column_name, extract_column_name_from_order_by};

pub mod array_enum_uuid_functions;
#[cfg(feature = "datafusion-integration")]
pub mod jsonb_functions;
/// ScalarValue → PG JSON 文本渲染（plan65 S14：json 紧凑/jsonb 空格双口径、
/// List/Struct 递归、json 保原文）。命名对象/数组由 JSON 改写层与
/// `pks_row_to_json_named` / `pks_json[b]_agg_named` 共用。
#[cfg(feature = "datafusion-integration")]
pub mod json_value_render;
/// plan65 S16：populate_record 列值的 PG 类型化渲染（int[] 族 JSON→PG 数组
/// 文本、json/jsonb/text/数值/布尔列分型；`__pks_cols2` 提示编解码）。
#[cfg(feature = "datafusion-integration")]
pub mod json_populate_render;
/// PG jsonpath 函数族（plan63 批 C，2026-10-16）：jsonb_path_query/query_array/
/// query_first/exists/match。解析器+求值器+PG jsonb 渲染器非门控（决策 2：
/// 纯 check 下也被编译覆盖），UDF 桥在模块内 `datafusion-integration` 门控。
pub mod jsonpath_functions;
/// PG tsvector 求值族（plan68 第一批）：to_tsvector/json_to_tsvector/
/// jsonb_to_tsvector。分词器+simple/english 词典+JSON 遍历计价器非门控
/// （同 jsonpath 决策 2），UDF 桥在模块内 `datafusion-integration` 门控。
pub mod tsvector_functions;
#[cfg(feature = "datafusion-integration")]
pub mod date_functions;
pub mod decimal_functions;
/// pgvector SQL 面 UDF 族（plan60 §9.3.7 → §9.3.8）：`::vector` cast 与距离
/// 操作符由 `pks-datafusion` 的 df_vectorop 改写为这些 UDF 调用。
#[cfg(feature = "datafusion-integration")]
pub mod vector_sql_functions;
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
        fn test_create_index_and_truncate_now_supported() {
            let p = plugin();
            // 建表
            let r = run(&p, "CREATE TABLE mt (id INT NOT NULL PRIMARY KEY, v VARCHAR(20))");
            assert!(r.success, "create failed: {:?}", r.message);
            // CREATE INDEX：现已接通内核 PksDb::create_index，success:true
            let r = run(&p, "CREATE INDEX idx_mt_v ON mt (v)");
            assert!(r.success, "create index failed: {:?}", r.message);
            assert!(
                r.message.as_deref().unwrap().contains("executed successfully"),
                "actual: {:?}",
                r.message
            );
            // TRUNCATE：现已接通内核真实清空，success:true（消除"已实现却报未支持"）
            let r = run(&p, "TRUNCATE TABLE mt");
            assert!(r.success, "truncate failed: {:?}", r.message);
            assert!(
                r.message.as_deref().unwrap().contains("executed successfully"),
                "actual: {:?}",
                r.message
            );
            // ALTER TABLE：现已接通内核 PksDb::alter_table（Task #72），
            // ADD COLUMN 真实成功（消除"已实现却报未支持"）。
            let r = run(&p, "ALTER TABLE mt ADD COLUMN c INT");
            assert!(r.success, "alter add column failed: {:?}", r.message);
            assert!(
                r.message.as_deref().unwrap().contains("executed successfully"),
                "actual: {:?}",
                r.message
            );
            // 新列可用：插入带 c 的行
            let r = run(&p, "INSERT INTO mt (id, v, c) VALUES (1, 'x', 9)");
            assert!(r.success, "insert into new column failed: {:?}", r.message);
            // 查询回读确认 c 已落位
            let r = run(&p, "SELECT * FROM mt WHERE id = 1");
            eprintln!("DEBUG mt SELECT * rows={:?}", r.rows);
            let r = run(&p, "SELECT id FROM mt WHERE id = 1");
            eprintln!("DEBUG mt SELECT id rows={:?}", r.rows);
            let r = run(&p, "SELECT c FROM mt WHERE id = 1");
            assert!(r.success);
            eprintln!("DEBUG mt SELECT c rows={:?} msg={:?}", r.rows, r.message);
            assert_eq!(r.rows.len(), 1, "expected 1 row with new column, got {:?}", r.rows);
            assert_eq!(r.rows[0]["c"], serde_json::json!(9), "new column value must persist");
        }

        #[test]
        fn test_drop_index_plugin_path() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE di (id INT NOT NULL PRIMARY KEY, v INT)");
            assert!(r.success);
            let r = run(&p, "CREATE INDEX idx_di_v ON di (v)");
            assert!(r.success, "create index failed: {:?}", r.message);
            // DROP INDEX：现已接通内核 PksDb::drop_index，success:true（不再落通用 DDL 兜底）
            let r = run(&p, "DROP INDEX idx_di_v");
            assert!(r.success, "drop index failed: {:?}", r.message);
            assert!(
                r.message.as_deref().unwrap().contains("executed successfully"),
                "actual: {:?}",
                r.message
            );
            // DROP 不存在的索引（无 IF EXISTS）→ failed
            let r = run(&p, "DROP INDEX idx_di_v");
            assert!(!r.success, "dropping missing index should fail without IF EXISTS");
            // DROP IF EXISTS 不存在 → 静默 success
            let r = run(&p, "DROP INDEX IF EXISTS idx_di_v");
            assert!(r.success, "if-exists drop should succeed: {:?}", r.message);
        }

        #[test]
        fn test_truncate_plugin_path_deletes_all_rows() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE tt (id INT NOT NULL PRIMARY KEY, v VARCHAR(20))");
            assert!(r.success);
            // 插入 3 行
            for i in 1..=3 {
                let r = run(&p, &format!("INSERT INTO tt (id, v) VALUES ({i}, 'row{i}')"));
                assert!(r.success, "insert {i} failed: {:?}", r.message);
            }
            // 截断前能查到 3 行
            let r = run(&p, "SELECT id FROM tt");
            assert!(r.success);
            assert_eq!(
                r.rows.len(),
                3,
                "expected 3 rows before truncate, got {:?}",
                r.rows
            );
            // TRUNCATE 真实清空
            let r = run(&p, "TRUNCATE TABLE tt");
            assert!(r.success, "truncate failed: {:?}", r.message);
            // 截断后 0 行
            let r = run(&p, "SELECT id FROM tt");
            assert!(r.success);
            assert_eq!(
                r.rows.len(),
                0,
                "expected 0 rows after truncate, got {:?}",
                r.rows
            );
        }

        #[test]
        fn test_execute_guards_parse_multi_and_translation_fail() {
            let p = plugin();
            // 解析失败
            let r = run(&p, "SELEC * FROM");
            assert!(!r.success);
            assert!(r.message.as_deref().unwrap().contains("SQL parsing failed"));
            // 多语句（G-03）：现在支持顺序执行、聚合为 batch（不再诚实拒绝）
            let r = run(&p, "CREATE TABLE mt (id INT); INSERT INTO mt VALUES (1); SELECT * FROM mt");
            assert!(r.success, "multi-statement should now execute: {:?}", r.message);
            let batch = r.batch.as_deref().expect("multi-statement returns a batch");
            assert_eq!(batch.len(), 3, "three statements => three per-statement results");
            assert!(batch.iter().all(|b| b.success), "all three statements should succeed");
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

        #[test]
        fn test_plugin_create_table_inline_unique_rejects_duplicate() {
            let p = plugin();
            // 内联列级 UNIQUE：建模进 entity.indexes(unique=true)，写路径 enforce_unique_index 自动强制
            let r = run(&p, "CREATE TABLE tu (id INT UNIQUE, v INT)");
            assert!(r.success, "create failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tu (id, v) VALUES (1, 10)");
            assert!(r.success, "first insert failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tu (id, v) VALUES (1, 20)");
            assert!(
                !r.success,
                "duplicate UNIQUE id must be rejected: {:?}",
                r.message
            );
            // 仅首行留存（证明约束真实 enforced，而非仅建模）
            let r = run(&p, "SELECT id FROM tu");
            assert!(r.success);
            assert_eq!(
                r.rows.len(),
                1,
                "only the first row should persist, got {:?}",
                r.rows
            );
        }

        #[test]
        fn test_plugin_create_table_inline_check_rejects_violation() {
            let p = plugin();
            // 列级 CHECK (age > 0)：建模进 entity.checks，写路径 enforce_row_constraints 自动强制
            let r = run(&p, "CREATE TABLE tc (id INT, age INT CHECK (age > 0))");
            assert!(r.success, "create failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tc (id, age) VALUES (1, 5)");
            assert!(r.success, "valid insert failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tc (id, age) VALUES (2, -1)");
            assert!(
                !r.success,
                "CHECK (age > 0) violation must be rejected: {:?}",
                r.message
            );
            let r = run(&p, "SELECT id FROM tc");
            assert!(r.success);
            assert_eq!(
                r.rows.len(),
                1,
                "only the valid row should persist, got {:?}",
                r.rows
            );
        }

        #[test]
        fn test_plugin_create_table_table_level_check_rejects_violation() {
            let p = plugin();
            // 表级 CHECK (lo < hi)：先前被 `ct.constraints` 静默忽略，现经 TableConstraint::Check 建模
            let r = run(&p, "CREATE TABLE tl (id INT, lo INT, hi INT, CHECK (lo < hi))");
            assert!(r.success, "create failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tl (id, lo, hi) VALUES (1, 1, 2)");
            assert!(r.success, "valid insert failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tl (id, lo, hi) VALUES (2, 9, 2)");
            assert!(
                !r.success,
                "table-level CHECK (lo < hi) violation must be rejected: {:?}",
                r.message
            );
            let r = run(&p, "SELECT id FROM tl");
            assert!(r.success);
            assert_eq!(
                r.rows.len(),
                1,
                "only the valid row should persist, got {:?}",
                r.rows
            );
        }

        #[test]
        fn test_plugin_create_table_inline_foreign_key_rejects_orphan() {
            let p = plugin();
            // 列级 FOREIGN KEY：建模进 entity.foreign_keys，写路径 enforce_foreign_keys 自动强制
            let r = run(&p, "CREATE TABLE pp (id INT PRIMARY KEY)");
            assert!(r.success, "create parent failed: {:?}", r.message);
            let r = run(&p, "CREATE TABLE cc (id INT PRIMARY KEY, pid INT REFERENCES pp(id))");
            assert!(r.success, "create child with FK failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO pp (id) VALUES (1)");
            assert!(r.success, "parent insert failed: {:?}", r.message);
            // 合法引用：父表存在对应键
            let r = run(&p, "INSERT INTO cc (id, pid) VALUES (1, 1)");
            assert!(r.success, "valid FK reference failed: {:?}", r.message);
            // 孤儿引用：父表无对应键 → 拒
            let r = run(&p, "INSERT INTO cc (id, pid) VALUES (2, 999)");
            assert!(
                !r.success,
                "orphan FK reference must be rejected: {:?}",
                r.message
            );
            let r = run(&p, "SELECT id FROM cc");
            assert!(r.success);
            assert_eq!(
                r.rows.len(),
                1,
                "only the valid FK row should persist, got {:?}",
                r.rows
            );
        }

        #[test]
        fn test_plugin_insert_select_copies_rows() {
            let p = plugin();
            // 源表 + 数据
            let r = run(&p, "CREATE TABLE src (id INT PRIMARY KEY, v VARCHAR(10))");
            assert!(r.success, "create src failed: {:?}", r.message);
            for i in 1..=3 {
                let r = run(&p, &format!("INSERT INTO src (id, v) VALUES ({i}, 'v{i}')"));
                assert!(r.success, "insert src {i} failed: {:?}", r.message);
            }
            // 目标表（不同列名，验证位置对位）
            let r = run(&p, "CREATE TABLE dst (a INT PRIMARY KEY, b VARCHAR(10))");
            assert!(r.success, "create dst failed: {:?}", r.message);
            // INSERT...SELECT：从 src 搬运到 dst
            let r = run(&p, "INSERT INTO dst (a, b) SELECT id, v FROM src");
            assert!(r.success, "insert-select failed: {:?}", r.message);
            // 目标表应有 3 行
            let r = run(&p, "SELECT a FROM dst");
            assert!(r.success);
            assert_eq!(r.rows.len(), 3, "expected 3 rows in dst, got {:?}", r.rows);
        }

        #[test]
        fn test_plugin_update_expression_assignment() {
            let p = plugin();
            let r = run(
                &p,
                "CREATE TABLE tu2 (id INT PRIMARY KEY, price INT)",
            );
            assert!(r.success, "create failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tu2 (id, price) VALUES (1, 10)");
            assert!(r.success, "insert 1 failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO tu2 (id, price) VALUES (2, 20)");
            assert!(r.success, "insert 2 failed: {:?}", r.message);
            // 表达式赋值：price = price * 2（仅 id=1）
            let r = run(&p, "UPDATE tu2 SET price = price * 2 WHERE id = 1");
            assert!(r.success, "update expr failed: {:?}", r.message);
            // 验证 id=1 翻倍、id=2 不变
            let r = run(&p, "SELECT id, price FROM tu2");
            assert!(r.success);
            assert_eq!(r.rows.len(), 2, "expected 2 rows, got {:?}", r.rows);
            let mut by_id: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
            for row in &r.rows {
                if let (Some(id), Some(price)) = (row.get("id").and_then(|v| v.as_i64()), row.get("price").and_then(|v| v.as_i64())) {
                    by_id.insert(id, price);
                }
            }
            assert_eq!(by_id.get(&1).copied(), Some(20), "id=1 price should double to 20");
            assert_eq!(by_id.get(&2).copied(), Some(20), "id=2 price should stay 20");
        }

        #[test]
        fn test_plugin_delete_returning() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE td (id INT PRIMARY KEY, v VARCHAR(10))");
            assert!(r.success, "create failed: {:?}", r.message);
            for i in 1..=3 {
                let r = run(&p, &format!("INSERT INTO td (id, v) VALUES ({i}, 'v{i}')"));
                assert!(r.success, "insert {i} failed: {:?}", r.message);
            }
            // DELETE ... RETURNING 捕获被删行（id=1）
            let r = run(&p, "DELETE FROM td WHERE id = 1 RETURNING id, v");
            assert!(r.success, "delete returning failed: {:?}", r.message);
            assert_eq!(r.rows.len(), 1, "expected 1 returned row, got {:?}", r.rows);
            assert_eq!(r.rows[0]["id"], serde_json::json!(1));
            assert_eq!(r.rows[0]["v"], serde_json::json!("v1"));
            // 表中剩余 2 行
            let r = run(&p, "SELECT id FROM td");
            assert!(r.success);
            assert_eq!(r.rows.len(), 2, "expected 2 rows left, got {:?}", r.rows);
        }

        #[test]
        fn test_plugin_complex_select_rejected_with_datafusion_hint() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE cpx (id INT PRIMARY KEY, v INT)");
            assert!(r.success, "create failed: {:?}", r.message);

            // 聚合查询：plugin 路径只有 DSQP 执行层、无 DataFusion，应被诚实拒绝
            // 并指向 HTTP /sql router 路径，而非静默丢结果。
            let r = run(&p, "SELECT COUNT(*) FROM cpx");
            assert!(!r.success, "complex aggregate SELECT must be rejected by plugin path");
            let msg = r.message.as_deref().unwrap_or_default();
            assert!(
                msg.contains("DataFusion") && msg.contains("/sql"),
                "rejection must point to the HTTP /sql router path: {msg}"
            );

            // JOIN 查询同样应被拒绝
            let r = run(
                &p,
                "SELECT a.id FROM cpx a JOIN cpx b ON a.id = b.id",
            );
            assert!(!r.success, "JOIN SELECT must be rejected by plugin path");
            assert!(
                r.message.as_deref().unwrap_or_default().contains("DataFusion"),
                "join rejection must mention DataFusion: {:?}",
                r.message
            );

            // 普通 SELECT 不受影响（不触发复杂查询边界）
            let r = run(&p, "SELECT * FROM cpx");
            assert!(r.success, "plain SELECT should still work on plugin path: {:?}", r.message);
        }

        #[test]
        fn test_plugin_distinct_cte_window_rejected_with_datafusion_hint() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE dcv (id INT PRIMARY KEY, v INT)");
            assert!(r.success, "create failed: {:?}", r.message);

            // DISTINCT：DSQP 行模型无法表达去重语义，应诚实拒绝并指向 router。
            let r = run(&p, "SELECT DISTINCT v FROM dcv");
            assert!(!r.success, "SELECT DISTINCT must be rejected by plugin path");
            assert!(
                r.message.as_deref().unwrap_or_default().contains("DataFusion"),
                "distinct rejection must mention DataFusion: {:?}",
                r.message
            );

            // CTE（WITH ...）：DSQP 无临时关系，应诚实拒绝。
            let r = run(&p, "WITH t AS (SELECT id FROM dcv) SELECT id FROM t");
            assert!(!r.success, "CTE (WITH) must be rejected by plugin path");
            assert!(
                r.message.as_deref().unwrap_or_default().contains("DataFusion"),
                "cte rejection must mention DataFusion: {:?}",
                r.message
            );

            // 窗口函数（OVER）：DSQP 无窗口语义，应诚实拒绝。
            let r = run(
                &p,
                "SELECT id, SUM(v) OVER (PARTITION BY id) FROM dcv",
            );
            assert!(!r.success, "window function must be rejected by plugin path");
            assert!(
                r.message.as_deref().unwrap_or_default().contains("DataFusion"),
                "window rejection must mention DataFusion: {:?}",
                r.message
            );

            // 普通 SELECT 不受影响
            let r = run(&p, "SELECT * FROM dcv");
            assert!(r.success, "plain SELECT should still work: {:?}", r.message);
        }

        // ─── Item 4 DML 增强边界验收（2026-10-01）：约束继承 + 路由不误伤 ───

        #[test]
        fn test_plugin_insert_select_inherits_check_constraint() {
            // INSERT...SELECT 的目标表带 CHECK：违例源行必须让整个写入被拒
            // （走 DsqpOperation::Insert/BulkInsert → executor 约束链，不应旁路）
            let p = plugin();
            let r = run(&p, "CREATE TABLE src_c (id INT PRIMARY KEY, v INT)");
            assert!(r.success);
            for (id, v) in [(1, 5), (2, -9)] {
                let r = run(&p, &format!("INSERT INTO src_c (id, v) VALUES ({id}, {v})"));
                assert!(r.success, "seed src {id}: {:?}", r.message);
            }
            let r = run(&p, "CREATE TABLE dst_c (id INT PRIMARY KEY, v INT CHECK (v >= 0))");
            assert!(r.success, "create dst: {:?}", r.message);
            let r = run(&p, "INSERT INTO dst_c (id, v) SELECT id, v FROM src_c");
            assert!(
                !r.success,
                "含 CHECK 违例源行的 INSERT...SELECT 必须失败（约束继承），got: {:?}",
                r.message
            );
            // 目标表不得残留部分写入（失败即整体拒绝）
            let r = run(&p, "SELECT id FROM dst_c");
            assert!(r.success);
            assert_eq!(r.rows.len(), 0, "违例批不得部分落库: {:?}", r.rows);
        }

        #[test]
        fn test_plugin_update_expr_inherits_check_constraint() {
            // UPDATE 表达式赋值（dml_enh 路径）产出违 CHECK 的新值必须被拒
            let p = plugin();
            let r = run(&p, "CREATE TABLE tu_c (id INT PRIMARY KEY, price INT CHECK (price <= 100))");
            assert!(r.success);
            let r = run(&p, "INSERT INTO tu_c (id, price) VALUES (1, 80)");
            assert!(r.success);
            // 80 * 2 = 160 > 100 → CHECK 违例，逐行 UPDATE 应被 executor 拒
            let r = run(&p, "UPDATE tu_c SET price = price * 2 WHERE id = 1");
            assert!(!r.success, "表达式赋值产出违 CHECK 值必须被拒（约束继承）");
            // 原值保留
            let r = run(&p, "SELECT price FROM tu_c WHERE id = 1");
            assert!(r.success);
            assert_eq!(r.rows[0]["price"], serde_json::json!(80), "违例更新不得生效");
        }

        #[test]
        fn test_plugin_literal_update_not_intercepted() {
            // 字面量赋值必须仍走直译路径（不被 dml_enh 拦截）：同值断言 + 成功
            let p = plugin();
            let r = run(&p, "CREATE TABLE tu_lit (id INT PRIMARY KEY, v INT)");
            assert!(r.success);
            let r = run(&p, "INSERT INTO tu_lit (id, v) VALUES (1, 7)");
            assert!(r.success);
            let r = run(&p, "UPDATE tu_lit SET v = 9 WHERE id = 1");
            assert!(r.success, "字面量 UPDATE 走直译不应失败: {:?}", r.message);
            let r = run(&p, "SELECT v FROM tu_lit WHERE id = 1");
            assert_eq!(r.rows[0]["v"], serde_json::json!(9), "字面量更新生效");
        }

        #[test]
        fn test_plugin_update_expr_integer_preserved() {
            // eval_key 求值走 f64 再回 JSON：整数结果必须保真为 i64（json_num
            // fract==0 分支），不得变 12.0（下游类型/显示会漂移）
            let p = plugin();
            let r = run(&p, "CREATE TABLE tu_i (id INT PRIMARY KEY, price INT)");
            assert!(r.success);
            let r = run(&p, "INSERT INTO tu_i (id, price) VALUES (1, 6)");
            assert!(r.success);
            let r = run(&p, "UPDATE tu_i SET price = price * 2 WHERE id = 1");
            assert!(r.success, "{:?}", r.message);
            let r = run(&p, "SELECT price FROM tu_i WHERE id = 1");
            assert_eq!(
                r.rows[0]["price"],
                serde_json::json!(12),
                "整数求值结果必须保真为 12 而非 12.0"
            );
        }

        // ─── Task #72：ALTER TABLE 全形态验收（plugin 路径接通内核 PksDb::alter_table）───

        #[test]
        fn test_plugin_alter_table_add_rename_drop_column() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE at1 (id INT NOT NULL PRIMARY KEY, a INT, b INT)");
            assert!(r.success, "create failed: {:?}", r.message);
            // ADD COLUMN
            let r = run(&p, "ALTER TABLE at1 ADD COLUMN c INT");
            assert!(r.success, "add column failed: {:?}", r.message);
            // RENAME COLUMN
            let r = run(&p, "ALTER TABLE at1 RENAME COLUMN a TO a2");
            assert!(r.success, "rename column failed: {:?}", r.message);
            // RENAME TABLE
            let r = run(&p, "ALTER TABLE at1 RENAME TO at1_renamed");
            assert!(r.success, "rename table failed: {:?}", r.message);
            // 新 schema 可写可查（证明 entity_graph 已变更）
            let r = run(&p, "INSERT INTO at1_renamed (id, a2, b, c) VALUES (1, 10, 20, 30)");
            assert!(r.success, "insert into altered schema failed: {:?}", r.message);
            let r = run(&p, "SELECT a2, b, c FROM at1_renamed WHERE id = 1");
            assert!(r.success);
            eprintln!("DEBUG at1_renamed rows={:?} msg={:?}", r.rows, r.message);
            assert_eq!(r.rows.len(), 1, "expected 1 row, got {:?}", r.rows);
            assert_eq!(r.rows[0]["a2"], serde_json::json!(10));
            assert_eq!(r.rows[0]["b"], serde_json::json!(20));
            assert_eq!(r.rows[0]["c"], serde_json::json!(30));
            // DROP COLUMN
            let r = run(&p, "ALTER TABLE at1_renamed DROP COLUMN b");
            assert!(r.success, "drop column failed: {:?}", r.message);
            let r = run(&p, "INSERT INTO at1_renamed (id, a2, c) VALUES (2, 11, 31)");
            assert!(r.success, "insert after drop column failed: {:?}", r.message);
        }

        #[test]
        fn test_plugin_alter_table_set_not_null_and_unique_constraint() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE at2 (id INT NOT NULL PRIMARY KEY, v INT)");
            assert!(r.success, "create failed: {:?}", r.message);
            // ALTER COLUMN v SET NOT NULL
            let r = run(&p, "ALTER TABLE at2 ALTER COLUMN v SET NOT NULL");
            assert!(r.success, "set not null failed: {:?}", r.message);
            // 显式 NULL 应被拒
            let r = run(&p, "INSERT INTO at2 (id, v) VALUES (1, NULL)");
            assert!(!r.success, "NOT NULL violation must be rejected");
            // 合法值可插入
            let r = run(&p, "INSERT INTO at2 (id, v) VALUES (1, 5)");
            assert!(r.success, "valid insert failed: {:?}", r.message);
            // ADD CONSTRAINT UNIQUE (v)
            let r = run(&p, "ALTER TABLE at2 ADD CONSTRAINT uq_v UNIQUE (v)");
            assert!(r.success, "add unique constraint failed: {:?}", r.message);
            // 重复 v=5 应被拒
            let r = run(&p, "INSERT INTO at2 (id, v) VALUES (2, 5)");
            assert!(!r.success, "duplicate UNIQUE v must be rejected");
            // DROP CONSTRAINT
            let r = run(&p, "ALTER TABLE at2 DROP CONSTRAINT uq_v");
            assert!(r.success, "drop constraint failed: {:?}", r.message);
            // 解除后可重复
            let r = run(&p, "INSERT INTO at2 (id, v) VALUES (2, 5)");
            assert!(r.success, "after drop constraint duplicate should be allowed: {:?}", r.message);
        }

        // ─── Task #73：CREATE/DROP VIEW（plugin 路径持久化，查询走 router）───

        #[test]
        fn test_plugin_create_drop_view_persists() {
            let p = plugin();
            let r = run(&p, "CREATE TABLE vt (id INT NOT NULL PRIMARY KEY, v INT)");
            assert!(r.success, "create failed: {:?}", r.message);
            // CREATE VIEW：plugin 路径持久化定义文本（不建 DataFusion 会话）
            let r = run(&p, "CREATE VIEW v_vt AS SELECT id, v FROM vt");
            assert!(r.success, "create view failed: {:?}", r.message);
            assert!(
                r.message.as_deref().unwrap().contains("persisted"),
                "actual: {:?}",
                r.message
            );
            // DROP VIEW：持久化同步移除
            let r = run(&p, "DROP VIEW v_vt");
            assert!(r.success, "drop view failed: {:?}", r.message);
        }

        #[test]
        fn test_plugin_create_materialized_view_rejected_on_plugin_path() {
            let p = plugin();
            let r = run(&p, "CREATE MATERIALIZED VIEW mv AS SELECT 1");
            assert!(!r.success, "materialized view must be rejected on plugin path");
            assert!(
                r.message.as_deref().unwrap().contains("HTTP /sql router"),
                "actual: {:?}",
                r.message
            );
        }

        // ─── Task #74：事务语句诚实化边界（plugin 路径单语句无状态）───

        #[test]
        fn test_plugin_transaction_statements_rejected_with_router_hint() {
            let p = plugin();
            for sql in [
                "BEGIN",
                "START TRANSACTION",
                "COMMIT",
                "ROLLBACK",
                "SAVEPOINT s1",
                "RELEASE SAVEPOINT s1",
            ] {
                let r = run(&p, sql);
                assert!(!r.success, "{sql} must be rejected by plugin path");
                let msg = r.message.as_deref().unwrap_or_default();
                assert!(
                    msg.to_lowercase().contains("router"),
                    "{sql} rejection must point to the HTTP /sql router path: {msg}"
                );
            }
        }
    }
}