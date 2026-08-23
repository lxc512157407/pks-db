//! SQL 解析器（基于 sqlparser-rs）
//!
//! 支持 14+ SQL 方言：PostgreSQL / MySQL / SQLite / ClickHouse / DuckDB / BigQuery / MSSQL / Oracle / Snowflake / Redshift / Hive / Databricks / AnsI / Generic

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

/// PKS-DB 方言：PostgreSQL 语法 + 启用 `FOR SYSTEM_TIME AS OF`（PITR 时间旅行）。
///
/// sqlparser 的 `TableFactor::Table.version: Option<TableVersion>` 字段只有当方言
/// override `supports_table_versioning() -> true` 时才会解析。PG/MySQL 方言默认关闭，
/// 我们在 PG 之上开启这一个能力，其余 token 行为完全复用 PostgreSqlDialect。
/// `SELECT ... FROM t FOR SYSTEM_TIME AS OF <expr>` 被原生解析进 AST，无需文本预处理，
/// DataFusion/PksTableProvider 在 AST 层统一消费。
#[derive(Debug)]
pub struct PksDialect;

impl Dialect for PksDialect {
    /// 开启 `FOR SYSTEM_TIME AS OF` / `VERSION AS OF` 解析（PITR 入口）
    fn supports_table_versioning(&self) -> bool {
        true
    }

    // Dialect trait 的三个必需方法（无默认实现），行为与 PostgreSqlDialect 一致
    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        PostgreSqlDialect {}.is_delimited_identifier_start(ch)
    }
    fn is_identifier_start(&self, ch: char) -> bool {
        PostgreSqlDialect {}.is_identifier_start(ch)
    }
    fn is_identifier_part(&self, ch: char) -> bool {
        PostgreSqlDialect {}.is_identifier_part(ch)
    }
}

/// 解析 SQL 为 Vec<Statement>
pub fn parse_sql(sql: &str) -> Result<Vec<Statement>, String> {
    // 用 PksDialect（PG 语法 + FOR SYSTEM_TIME AS OF 支持）
    let dialect = PksDialect;

    match Parser::new(&dialect).try_with_sql(sql) {
        Ok(mut parser) => parser
            .parse_statements()
            .map_err(|e| format!("SQL parsing failed (PksDialect/PostgreSQL dialect: {})", e)),
        Err(e) => {
            let mysql_dialect = MySqlDialect {};
            match Parser::new(&mysql_dialect).try_with_sql(sql) {
                Ok(mut parser) => parser
                    .parse_statements()
                    .map_err(|e| format!("SQL parsing failed (MySQL dialect: {})", e)),
                Err(mysql_e) => Err(format!(
                    "SQL parsing failed (PostgreSQL: {}, MySQL: {})",
                    e, mysql_e
                )),
            }
        }
    }
}

/// 辅助函数：从 Statement 中提取表名
pub fn extract_table_name(statement: &Statement) -> Option<String> {
    match statement {
        Statement::Query(query) => {
            // 从 FROM 子句提取表名
            extract_table_from_body(&query.body)
        }
        Statement::Insert { 0: insert } => {
            // sqlparser 0.62: insert.table 是 TableObject
            match &insert.table {
                sqlparser::ast::TableObject::TableName(name) => {
                    let full = extract_object_name(name);
                    Some(
                        full.rsplit_once('.')
                            .map(|(_, b)| b.to_string())
                            .unwrap_or(full),
                    )
                }
                _ => None,
            }
        }
        Statement::Update { 0: update } => {
            // sqlparser 0.62: update.table 是 TableWithJoins
            extract_table_from_table_with_joins(&update.table)
        }
        Statement::Delete { 0: delete } => {
            // sqlparser 0.62: delete.from 是 FromTable 类型
            extract_table_from_from_table(&delete.from)
        }
        _ => None,
    }
}

/// 从 ObjectName 提取字符串
pub fn extract_object_name(obj_name: &sqlparser::ast::ObjectName) -> String {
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

/// 从 TableWithJoins 提取表名
pub fn extract_table_from_table_with_joins(twj: &sqlparser::ast::TableWithJoins) -> Option<String> {
    extract_table_from_table_factor(&twj.relation)
}

/// 从 TableFactor 提取表名（公开函数，供 translator 使用）
pub fn extract_table_from_table_factor(table: &sqlparser::ast::TableFactor) -> Option<String> {
    match table {
        sqlparser::ast::TableFactor::Table { name, .. } => {
            let table_name = extract_object_name(name);
            if let Some(pos) = table_name.rfind('.') {
                Some(table_name[pos + 1..].to_string())
            } else {
                Some(table_name)
            }
        }
        _ => None,
    }
}

/// 从 FromTable 提取首表名（DELETE FROM ... 用）
pub fn extract_table_from_from_table(from_table: &sqlparser::ast::FromTable) -> Option<String> {
    use sqlparser::ast::FromTable;
    let twj = match from_table {
        FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
    };
    twj.first()
        .and_then(|t| extract_table_from_table_factor(&t.relation))
}

/// 辅助函数：从查询体中提取表名
pub fn extract_table_from_body(body: &sqlparser::ast::SetExpr) -> Option<String> {
    match body {
        sqlparser::ast::SetExpr::Select(select) => {
            // 从 FROM 中提取表名
            if !select.from.is_empty() {
                extract_table_from_table_with_joins(&select.from[0])
            } else {
                None // 无 FROM 子句
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_select() {
        let sql = "SELECT * FROM users WHERE age > 18";
        let statements = parse_sql(sql).unwrap();
        let table = extract_table_name(&statements[0]).unwrap();
        assert_eq!(table, "users");
    }

    #[test]
    fn test_parse_insert() {
        let sql = "INSERT INTO users (name, age) VALUES ('Alice', 25)";
        let statements = parse_sql(sql).unwrap();
        let table = extract_table_name(&statements[0]).unwrap();
        assert_eq!(table, "users");
    }

    #[test]
    fn test_parse_mysql() {
        let sql = "SELECT * FROM users LIMIT 10";
        let statements = parse_sql(sql).unwrap();
        let table = extract_table_name(&statements[0]).unwrap();
        assert_eq!(table, "users");
    }
}
