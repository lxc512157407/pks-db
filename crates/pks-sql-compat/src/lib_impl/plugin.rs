//! SqlCompatPlugin（自 lib.rs 1:1 下沉）：new + execute 主链。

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
}

#[cfg(feature = "sql-compat")]
use crate::engine::PksDb;
use serde::{Deserialize, Serialize};
#[cfg(feature = "sql-compat")]
use sqlparser::ast::{Delete, Expr, Insert, Merge, ObjectName, Statement, Update};
use crate::SqlResponse;

/// SQL 兼容插件（Feature gate 控制）
#[cfg(feature = "sql-compat")]
pub struct SqlCompatPlugin {
    pub(crate) db: std::sync::Arc<PksDb>,
}

#[cfg(feature = "sql-compat")]
impl SqlCompatPlugin {
    /// 创建新插件
    pub fn new(db: std::sync::Arc<PksDb>) -> Self {
        Self { db }
    }

    /// 执行 SQL（核心入口）。
    ///
    /// 支持分号分隔的多语句批处理（G-03）：逐条顺序执行、失败即停，结果聚合为
    /// `SqlResponse.batch`。单语句请求保持原有单一响应形态（pgwire 等消费方兼容）。
    pub async fn execute(&self, sql: &str) -> SqlResponse {
        let start = std::time::Instant::now();

        // plan64：SNAPSHOT TABLE parse 前拦截——sqlparser 无 SNAPSHOT 关键字，
        // 走 parse 恒 ParserError（raw 前缀分支永不可达，e2e 实锤后已从
        // handle_ddl_statement 删除死分支）。此拦截与 handle_sql_post 的
        // try_handle_snapshot_table 同语义（两条入口都可用），去注释逻辑
        // 从简：plugin 单语句路径按 trim 前缀判。
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.len() >= 14 && trimmed[..14].eq_ignore_ascii_case("snapshot table") {
            return self.handle_snapshot_table(trimmed, start).await;
        }

        // Step 1: 解析 SQL（支持多语句）
        let statements = match crate::sql_compat::parser::parse_sql(sql) {
            Ok(stmts) => stmts,
            Err(e) => return SqlResponse::error(format!("SQL parsing failed: {}", e)),
        };
        if statements.is_empty() {
            return SqlResponse::error("empty SQL statement".into());
        }

        // 单语句：保持原有行为（响应形态不变，pgwire 等消费方无需改造）
        if statements.len() == 1 {
            return self.execute_one(statements.into_iter().next().unwrap(), sql, start).await;
        }

        // 多语句批处理：顺序执行、失败即停（G-03）。
        // 语义对齐 PG simple query 的非自动回滚行为——plugin 路径无跨请求事务，
        // 批内顺序执行即可；某条失败后停止执行剩余语句，已生效的副作用不回滚。
        let mut results: Vec<SqlResponse> = Vec::with_capacity(statements.len());
        for stmt in statements {
            let r = self.execute_one(stmt, sql, start).await;
            let ok = r.success;
            results.push(r);
            if !ok {
                break;
            }
        }
        let all_ok = results.iter().all(|r| r.success);
        SqlResponse {
            success: all_ok,
            rows: vec![],
            message: if all_ok {
                None
            } else {
                Some(format!(
                    "batch aborted after {} statement(s); see `batch` field for per-statement results",
                    results.len()
                ))
            },
            execution_time_us: None,
            batch: Some(results),
        }
    }

    /// plan64：SNAPSHOT TABLE 执行（parse 前拦截分支，plugin 路径）。
    /// 解析 `SNAPSHOT TABLE <t> [AS <name>]`：大小写不敏感、表名支持反引号/
    /// 双引号；无表名显式拒绝。语义与 mcp 的 try_handle_snapshot_table 一致
    /// （两条入口 router /sql 与 pgwire/MCP plugin 都可用）。
    async fn handle_snapshot_table(&self, trimmed_sql: &str, start: std::time::Instant) -> SqlResponse {
        let execution_time = start.elapsed().as_micros() as u64;
        // 表名体 = 前缀之后的部分（原串切片保大小写；前缀 14 字节 "snapshot table"）
        let body = trimmed_sql[14..].trim();
        if body.is_empty() {
            return SqlResponse {
                success: false,
                rows: vec![],
                message: Some("SNAPSHOT TABLE requires a table name".into()),
                execution_time_us: Some(execution_time),
                batch: None,
            };
        }
        let (table_raw, name) = match body.split_once(char::is_whitespace) {
            Some((t, r)) => match r.trim().to_lowercase().strip_prefix("as ") {
                Some(n) => (t, Some(n.trim().to_string())),
                None => (t, None),
            },
            None => (body, None),
        };
        let table = table_raw.trim_matches('"').trim_matches('`');
        match self.db.snapshot_table(table, name.as_deref()).await {
            Ok(watermark) => SqlResponse {
                success: true,
                rows: vec![],
                message: Some(format!(
                    "SNAPSHOT TABLE {table} completed: commit watermark = {watermark} \
                     (SELECT ... FROM {table} TIMESTAMP AS OF {watermark} reads this generation)"
                )),
                execution_time_us: Some(execution_time),
                batch: None,
            },
            Err(e) => SqlResponse {
                success: false,
                rows: vec![],
                message: Some(format!("SNAPSHOT TABLE {table} failed: {e}")),
                execution_time_us: Some(execution_time),
                batch: None,
            },
        }
    }

    /// 执行单条语句（G-03 批处理拆分出的公共路径）。
    async fn execute_one(
        &self,
        statement: Statement,
        sql: &str,
        start: std::time::Instant,
    ) -> SqlResponse {
        // D 梯队边界诚实化：事务控制语句（BEGIN/START TRANSACTION / COMMIT / ROLLBACK /
        // SAVEPOINT / RELEASE SAVEPOINT）在 plugin（pgwire/MCP）路径不被支持——该路径
        // 是单语句、无状态、无跨请求会话的，无法承载跨语句事务或保存点栈。明确指向
        // HTTP /sql router 路径（其经 executor 原生事务 + TxnSessionRegistry
        // 支持跨请求事务与 SAVEPOINT / ROLLBACK TO / RELEASE），而非静默走入翻译器
        // 的"unsupported SQL type" 兜底。
        if matches!(
            statement,
            Statement::StartTransaction { .. }
                | Statement::Commit { .. }
                | Statement::Rollback { .. }
                | Statement::Savepoint { .. }
                | Statement::ReleaseSavepoint { .. }
        ) {
            return SqlResponse::error(
                "transactions (BEGIN/START TRANSACTION/COMMIT/ROLLBACK/SAVEPOINT/RELEASE) are not supported on the pgwire/MCP plugin path, which is single-statement and stateless; use the HTTP /sql router path, which supports transactional execution".into(),
            );
        }

        // Item 4 DML 增强拦截：INSERT...SELECT / UPDATE 表达式赋值 / DELETE RETURNING。
        // 这些形态基础转译器无法表达为纯 DSQP；plugin 路径无 DataFusion，故在此用
        // 引擎原语等价实现（见 lib_impl/dml_enh.rs）。
        if let Statement::Insert { 0: insert } = &statement {
            // plan61 §六.1：RETURNING 优先于 INSERT..SELECT 判定（select 源 +
            // RETURNING 的组合走 readback 诚实拒绝分支，而非 select 路径静默丢 returning）
            if insert.returning.is_some() {
                return self.handle_insert_returning(insert.clone()).await;
            }
            if crate::lib_impl::dml_enh::is_insert_select(insert) {
                return self.handle_insert_select(insert.clone()).await;
            }
        }
        if let Statement::Update { 0: update } = &statement {
            if update
                .assignments
                .iter()
                .any(|a| !crate::lib_impl::dml_enh::is_literal_expr(&a.value))
            {
                return self.handle_update_expr(update.clone()).await;
            }
        }
        if let Statement::Delete { 0: delete } = &statement {
            if delete.returning.is_some() {
                return self.handle_delete_returning(delete.clone()).await;
            }
        }

        // MERGE INTO ... USING ... ON ... WHEN ...：plugin 路径无 DataFusion，用引擎原语
        // 等价编排（见 lib_impl/merge.rs）。必须在基础转译器之前拦截，否则会落入
        // "unsupported SQL type" 兜底。
        if let Statement::Merge(merge) = &statement {
            return self.handle_merge(merge).await;
        }

        // Item 5 plugin 边界诚实化：聚合/GROUP BY/JOIN/子查询需要 DataFusion，
        // 而 plugin（pgwire/MCP）路径只有 DSQP 执行层、无 DataFusion。这类查询若走
        // 基础转译器可能静默丢结果或抛晦涩错误，故在此结构性探测并给出清晰指引，
        // 要求改走 HTTP /sql router 路径（DataFusion 兜底）。
        if matches!(statement, Statement::Query(_))
            && crate::lib_impl::dml_enh::is_complex_select(&statement)
        {
            return SqlResponse::error(
                "this query uses aggregates/GROUP BY/JOIN/subqueries which require the HTTP /sql router path (DataFusion-backed); the pgwire/MCP plugin path is DSQP-only".into(),
            );
        }

        // Step 2: 尝试转译为 DsqpRequest（用于DML语句）
        // 无列清单 INSERT 需要 schema 列序对位 VALUES（🔴 静默丢数据修复）。
        let schema_lookup = |table: &str| -> Option<Vec<String>> {
            self.db
                .entity_graph_handle()
                .get(table)
                .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
        };
        let translation_result = crate::sql_compat::translator::translate_statement_to_dsqp_with_schema(
            statement.clone(),
            &schema_lookup,
        );

        // Step 3: 检查是否为DDL语句
        if let Err(msg) = translation_result {
            if msg.starts_with("DDL_STATEMENT:") {
                // DDL 语句处理
                return self.handle_ddl_statement(statement, sql, start).await;
            }
            return SqlResponse::error(format!("SQL translation failed: {}", msg));
        }

        // Step 4: 执行 DsqpRequest（复用现有执行层）
        let dsqp_request = translation_result.unwrap();

        match self.db.execute_async(dsqp_request).await {
            Ok(response) => {
                let execution_time = start.elapsed().as_micros() as u64;
                // plan62 F-03①：UPDATE 0 行命中（引擎 NotFound error 响应）在 SQL
                // 语义下是 no-op 成功（PG/MySQL/SQLite 对齐），单点判定翻转。
                if crate::lib_impl::update_semantics::is_no_match_update_response(
                    &response.operation,
                    &response.status,
                    response.error_code.as_ref(),
                ) {
                    return SqlResponse {
                        success: true,
                        rows: vec![],
                        message: None,
                        execution_time_us: Some(execution_time),
                        batch: None,
                    };
                }
                // 将 DsqpResponse.data 转换为 JSON rows
                let rows: Vec<serde_json::Value> = response
                    .data
                    .into_iter()
                    .map(|row| serde_json::json!(row))
                    .collect();
                SqlResponse {
                    success: response.status == "success",
                    rows,
                    message: response.error,
                    execution_time_us: Some(execution_time),
                    batch: None,
                }
            }
            Err(e) => SqlResponse::error(format!("execution failed: {}", e)),
        }
    }
}
