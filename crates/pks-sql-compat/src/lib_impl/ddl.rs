//! DDL 处理与列名提取（自 lib.rs 1:1 下沉）：handle_ddl_statement + extract 辅助。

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
use super::plugin::SqlCompatPlugin;
use crate::SqlResponse;
use crate::extract_object_name;

impl SqlCompatPlugin {
    /// 🎯 处理 DDL 语句
    /// 复杂度来自 DDL 语句类型的逐分支处理。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) async fn handle_ddl_statement(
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

            // ALTER TABLE - 兼容翻译层不透传，诚实化报错（#15 修复）。
            // 原先返回 success:true 会误导用户以为已生效。
            // 2026-09-29 更正消息：内核自 Plan52 起已支持 RENAME TABLE /
            // RENAME COLUMN / ADD COLUMN（PaxTable 元数据级，经 pks-datafusion
            // router SQL 路径提供）——本层拒绝是翻译面范围决策，非内核能力缺失。
            Statement::AlterTable { .. } => {
                let execution_time = start.elapsed().as_micros() as u64;
                SqlResponse {
                    success: false,
                    rows: vec![],
                    message: Some(
                        "ALTER TABLE is not handled by the sql-compat translation layer (pgwire path); use the HTTP /sql router path instead. The kernel supports: RENAME TABLE, RENAME COLUMN, ADD COLUMN, and metadata-only ALTER COLUMN ... SET/DROP NOT NULL and SET/DROP DEFAULT. DROP COLUMN / type change remain engine-level (Plan53) — use the rebuild-table workflow (create new table → import → drop old) or the DSQP admin API.".into(),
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
                    // 提取 NOT NULL / PRIMARY KEY / DEFAULT / AUTO_INCREMENT 约束
                    let mut nullable = true;
                    let mut primary_key = false;
                    let mut default: Option<serde_json::Value> = None;
                    // BATCH-31：MySQL AUTO_INCREMENT 落 DialectSpecific(Vec<Token>)——
                    // tokens 含 AUTO_INCREMENT 标识符即置位（值已在 key 分配面
                    // 复用 next_auto_id，此处只补列位语义）
                    let mut auto_increment = false;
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
                                    crate::sql_compat::translator_filters::extract_expr_value(expr)
                                {
                                    default = Some(v);
                                }
                            }
                            ColumnOption::DialectSpecific(tokens) => {
                                if tokens.iter().any(|t| {
                                    t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                }) {
                                    auto_increment = true;
                                    // MySQL：AUTO_INCREMENT 列隐含 NOT NULL
                                    nullable = false;
                                }
                            }
                            // 约束诚实化（2026-09-29，填补审计缺口 #1）：列级 UNIQUE /
                            // CHECK / FOREIGN KEY 此前被 `_ => {}` 静默忽略——用户以为
                            // 约束生效实际从不 enforcement。现显式拒绝并给出可操作指引。
                            ColumnOption::Unique { .. }
                            | ColumnOption::Check(_)
                            | ColumnOption::ForeignKey { .. } => {
                                return SqlResponse {
                                    success: false,
                                    rows: vec![],
                                    message: Some(format!(
                                        "column '{}' declares UNIQUE / CHECK / FOREIGN KEY: PKS-DB does not yet enforce these constraints. Drop the constraint, or enforce it at the application layer / via the DSQP admin API",
                                        col.name
                                    )),
                                    execution_time_us: Some(execution_time),
                                };
                            }
                            _ => {} // 其余选项（CharacterSet/Comment/OnUpdate 等）暂忽略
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
                        auto_increment,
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

                let entity = EntityDef {
                    table_name: leaf.clone(),
                    fields,
                    ..Default::default()
                };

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
                    message: Some("DDL statement received but not yet supported for execution".to_string()),
                    execution_time_us: Some(execution_time),
                }
            }
        }
    }
}

/// 从表达式提取列名（简化版本，用于DDL处理）
#[cfg(feature = "sql-compat")]
#[allow(dead_code)] // DDL 演进保留的解析辅助
pub(crate) fn extract_column_name(expr: &Expr) -> String {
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
#[allow(dead_code)] // DDL 演进保留的解析辅助
pub(crate) fn extract_column_name_from_order_by(col: &sqlparser::ast::OrderByExpr) -> String {
    extract_column_name(&col.expr)
}
