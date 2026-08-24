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
use crate::protocol::DsqpRequest;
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
        let translation_result = translator::translate_statement_to_dsqp_with_schema(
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
            Err(e) => SqlResponse::error(format!("execution failed: {}", e)),
        };

        result
    }

    /// 🎯 处理 DDL 语句
    async fn handle_ddl_statement(
        &self,
        statement: Statement,
        sql: &str,
        start: std::time::Instant,
    ) -> SqlResponse {
        use sqlparser::ast::Statement;

        match statement {
            // CREATE INDEX - 🟠-17b.2 修复：诚实化——返回 success:false。
            // 原先返回 success:true 但消息说"待实现"，操作者收到成功响应会依赖不存在的索引
            // 做查询优化（如 force index），实际索引从未创建。与 ALTER TABLE 诚实化错误对齐。
            Statement::CreateIndex { .. } => {
                let execution_time = start.elapsed().as_micros() as u64;
                SqlResponse {
                    success: false,
                    rows: vec![],
                    message: Some(
                        "CREATE INDEX not yet supported: index creation is not implemented; use the kernel API to create indexes"
                            .into(),
                    ),
                    execution_time_us: Some(execution_time),
                }
            }

            // DROP TABLE - 接通内核 PksDb::drop_table（#16 修复）。
            // 内核 drop_table 完整实现：schema_lock + 不可变表保护 + 存储删除 +
            // entity/relation 清理 + 缓存失效 + 持久化。原先返回 success:false 提示走
            // DataFusion，但 DataFusion 路径同样删不了（PksTableProvider 无 drop 钩子）。
            Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Table,
                names,
                if_exists,
                ..
            } => {
                let execution_time = start.elapsed().as_micros() as u64;
                let mut last_err: Option<String> = None;
                for name in names {
                    let full = extract_object_name(&name);
                    let table = full
                        .rsplit_once('.')
                        .map(|(_, b)| b.to_string())
                        .unwrap_or(full);
                    match self.db.drop_table(&table) {
                        Ok(()) => {}
                        // IF EXISTS：表不存在时静默跳过（SQL 语义）
                        Err(crate::error::PksError::TableNotFound(_)) if if_exists => {}
                        Err(e) => {
                            last_err = Some(e.to_string());
                            break;
                        }
                    }
                }
                if let Some(err) = last_err {
                    SqlResponse {
                        success: false,
                        rows: vec![],
                        message: Some(format!("DROP TABLE failed: {err}")),
                        execution_time_us: Some(execution_time),
                    }
                } else {
                    SqlResponse {
                        success: true,
                        rows: vec![],
                        message: Some("DROP TABLE executed successfully".into()),
                        execution_time_us: Some(execution_time),
                    }
                }
            }

            // TRUNCATE TABLE - 🟠-17b.1 修复：诚实化——返回 success:false。
            // 原先返回 success:true 但消息说"待实现"，操作者收到成功响应会认为表已清空——
            // 实际数据完好无损。与 ALTER TABLE 的诚实化错误（success:false）对齐。
            Statement::Truncate { .. } => {
                let execution_time = start.elapsed().as_micros() as u64;
                SqlResponse {
                    success: false,
                    rows: vec![],
                    message: Some(
                        "TRUNCATE TABLE not yet supported; use DELETE FROM <table> (without WHERE) for full-table deletion"
                            .into(),
                    ),
                    execution_time_us: Some(execution_time),
                }
            }

            // SHOW TABLES - 直接从 entity_graph 获取
            _ if matches!(statement, Statement::Query(_))
                && sql.to_lowercase().contains("show tables") =>
            {
                let mut table_names = Vec::new();

                for entry in self.db.entity_graph().iter() {
                    table_names.push(entry.key().clone());
                }

                let execution_time = start.elapsed().as_micros() as u64;
                let rows: Vec<serde_json::Value> = table_names
                    .iter()
                    .map(|name| serde_json::json!({"table_name": name}))
                    .collect();

                SqlResponse {
                    success: true,
                    rows,
                    message: Some(format!("showing {} tables", table_names.len())),
                    execution_time_us: Some(execution_time),
                }
            }

            // 🎯 简化 DESCRIBE 处理：暂时只返回消息
            // 实际实现需要从 SQL 字符串中解析表名
            _ if sql.to_lowercase().starts_with("describe")
                || sql.to_lowercase().starts_with("desc") =>
            {
                let execution_time = start.elapsed().as_micros() as u64;
                SqlResponse {
                    success: true,
                    rows: vec![],
                    message: Some("DESCRIBE operation received (concrete behavior not yet implemented)".into()),
                    execution_time_us: Some(execution_time),
                }
            }

            // ALTER TABLE - 引擎层零列级改表能力，诚实化报错（#15 修复）。
            // 原先返回 success:true 会误导用户以为已生效。
            Statement::AlterTable { .. } => {
                let execution_time = start.elapsed().as_micros() as u64;
                SqlResponse {
                    success: false,
                    rows: vec![],
                    message: Some(
                        "ALTER TABLE not yet supported: the PKS-DB kernel has no column-level ALTER capability; manage schemas via the DSQP schema API".into(),
                    ),
                    execution_time_us: Some(execution_time),
                }
            }

            // CREATE TABLE — 接通内核 PksDb::create_table（#16 类型 DDL）。
            // 解析列定义（含类型/NOT NULL/PRIMARY KEY）→ 构造 EntityDef → create_table。
            // 存储层对所有类型已实现（FieldType/Arrow/ExtendedValue/编码），本处补 SQL 转译闭环。
            Statement::CreateTable(ct) => {
                use crate::entity::{EntityDef, FieldDef};
                use crate::sql_compat::translator::sql_data_type_to_field_type;
                let execution_time = start.elapsed().as_micros() as u64;

                let table_name = extract_object_name(&ct.name);
                let leaf = table_name
                    .rsplit_once('.')
                    .map(|(_, b)| b.to_string())
                    .unwrap_or(table_name);

                // 构造列定义
                let mut fields = Vec::new();
                let mut pk_set = false;
                for col in &ct.columns {
                    let field_type = match sql_data_type_to_field_type(&col.data_type) {
                        Ok(ft) => ft,
                        Err(e) => {
                            return SqlResponse {
                                success: false,
                                rows: vec![],
                                message: Some(format!("column '{}' type parsing failed: {e}", col.name)),
                                execution_time_us: Some(execution_time),
                            };
                        }
                    };
                    // 提取 NOT NULL / PRIMARY KEY / DEFAULT 约束
                    let mut nullable = true;
                    let mut primary_key = false;
                    let mut default: Option<serde_json::Value> = None;
                    for opt_def in &col.options {
                        use sqlparser::ast::ColumnOption;
                        match &opt_def.option {
                            ColumnOption::NotNull => nullable = false,
                            ColumnOption::Null => nullable = true,
                            ColumnOption::PrimaryKey(_) => {
                                primary_key = true;
                                nullable = false;
                            }
                            ColumnOption::Default(expr) => {
                                if let Ok(Some(v)) =
                                    crate::sql_compat::translator::extract_expr_value(expr)
                                {
                                    default = Some(v);
                                }
                            }
                            _ => {} // 其余约束（UNIQUE/CHECK/REFERENCES）暂忽略
                        }
                    }
                    if primary_key {
                        pk_set = true;
                    }
                    fields.push(FieldDef {
                        name: col.name.value.clone(),
                        field_type,
                        primary_key,
                        nullable,
                        default,
                        ..Default::default()
                    });
                }

                if fields.is_empty() {
                    return SqlResponse {
                        success: false,
                        rows: vec![],
                        message: Some("CREATE TABLE requires at least one column".into()),
                        execution_time_us: Some(execution_time),
                    };
                }

                let mut entity = EntityDef::default();
                entity.table_name = leaf.clone();
                entity.fields = fields;

                match self.db.create_table(entity) {
                    Ok(()) => {
                        let msg = if pk_set {
                            format!("CREATE TABLE '{leaf}' executed successfully")
                        } else {
                            format!("CREATE TABLE '{leaf}' executed successfully (no primary key defined)")
                        };
                        SqlResponse {
                            success: true,
                            rows: vec![],
                            message: Some(msg),
                            execution_time_us: Some(execution_time),
                        }
                    }
                    // 注：create_table 对重名表是幂等的（返回已存在表，不报错），
                    // 故 IF NOT EXISTS 无需特殊处理——重复创建天然安全。
                    Err(e) => SqlResponse {
                        success: false,
                        rows: vec![],
                        message: Some(format!("CREATE TABLE failed: {e}")),
                        execution_time_us: Some(execution_time),
                    },
                }
            }

            // 其他 DDL 语句
            _ => {
                let execution_time = start.elapsed().as_micros() as u64;
                SqlResponse {
                    success: false,
                    rows: vec![],
                    message: Some(format!("DDL statement received but not yet supported for execution")),
                    execution_time_us: Some(execution_time),
                }
            }
        }
    }
}

/// 从表达式提取列名（简化版本，用于DDL处理）
#[cfg(feature = "sql-compat")]
fn extract_column_name(expr: &Expr) -> String {
    match expr {
        Expr::Identifier(ident) => ident.value.clone(),
        Expr::CompoundIdentifier(idents) => idents
            .iter()
            .map(|id| id.value.as_str())
            .collect::<Vec<&str>>()
            .join("."),
        _ => String::new(),
    }
}

/// 从 OrderByExpr 提取列名
#[cfg(feature = "sql-compat")]
fn extract_column_name_from_order_by(col: &sqlparser::ast::OrderByExpr) -> String {
    extract_column_name(&col.expr)
}

// 导出子模块
pub mod array_enum_uuid_functions;
pub mod date_functions;
pub mod decimal_functions;
#[cfg(all(feature = "sql-compat", feature = "datafusion-integration"))]
pub mod functions;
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
