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
use sqlparser::ast::{Expr, ObjectName, Statement};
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

    /// 执行 SQL 查询（核心入口）
    pub async fn execute(&self, sql: &str) -> SqlResponse {
        let start = std::time::Instant::now();

        // Step 1: 解析 SQL
        let statements = match crate::sql_compat::parser::parse_sql(sql) {
            Ok(stmts) => stmts,
            Err(e) => return SqlResponse::error(format!("SQL parsing failed: {}", e)),
        };

        // 仅支持单语句查询
        let statement = if statements.len() == 1 {
            statements.into_iter().next().unwrap()
        } else {
            return SqlResponse::error("only single-statement queries are supported (batch statements not yet supported)".into());
        };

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
                }
            }
            Err(e) => SqlResponse::error(format!("execution failed: {}", e)),
        }
    }
}
