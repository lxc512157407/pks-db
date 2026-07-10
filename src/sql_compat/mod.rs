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

use crate::engine::PksDb;
use crate::protocol::DsqpRequest;
use serde::{Deserialize, Serialize};

/// SQL 查询请求
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SqlRequest {
    pub sql: String,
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

/// SQL 兼容插件（Feature gate 控制）
#[cfg(feature = "sql-compat")]
pub struct SqlCompatPlugin {
    db: std::sync::Arc<PksDb>,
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
        let statements = match parser::parse_sql(sql) {
            Ok(stmts) => stmts,
            Err(e) => return SqlResponse::error(format!("SQL 解析失败: {}", e)),
        };

        // 仅支持单语句查询
        let statement = if statements.len() == 1 {
            statements.into_iter().next().unwrap()
        } else {
            return SqlResponse::error("仅支持单语句查询（批量语句暂不支持）".into());
        };

        // Step 2: 转译为 DsqpRequest
        let dsqp_request = match translator::translate_statement_to_dsqp(statement) {
            Ok(req) => req,
            Err(e) => return SqlResponse::error(format!("SQL 转译失败: {}", e)),
        };

        // Step 3: 执行 DsqpRequest（复用现有执行层）
        let result = match self.db.execute_async(dsqp_request).await {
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
            Err(e) => SqlResponse::error(format!("执行失败: {}", e)),
        };

        result
    }
}

// 导出子模块
#[cfg(feature = "sql-compat")]
pub mod handler;
#[cfg(feature = "sql-compat")]
pub mod parser;
#[cfg(feature = "sql-compat")]
pub mod translator;
