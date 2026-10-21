//! AST 表名提取组（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::rewrite_partition::{matching_paren, split_top_level_commas};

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

/// 从 ObjectName 提取字符串。
///
/// 裸标识符折叠小写、带引号保留原样（SQL 标准大小写敏感语义）——与
/// translator/entry.rs 的 extract_object_name、route.rs CREATE TABLE 的
/// leaf_name 折叠**双侧对称**。此前本版本原样返回（不折叠）：DDL 建表侧
/// 折叠出实体 "tb"，SELECT 转译（本函数）产出 "TB" → get_entity 未命中 →
/// 被判"非 DSQP 表"回退 DataFusion——大写建的表 SELECT 永远绕开 DSQP
/// 直译路径（date 等值缺陷因此暴露；BATCH-104 §一，2026-10-21 探针矩阵
/// 实锤：TA/TA 命中 DSQP、TB/tb 落 DF，同 schema 同数据行为相反）。
pub fn extract_object_name(obj_name: &sqlparser::ast::ObjectName) -> String {
    obj_name
        .0
        .iter()
        .map(|part| match part {
            sqlparser::ast::ObjectNamePart::Identifier(ident) => {
                if ident.quote_style.is_some() {
                    ident.value.clone()
                } else {
                    ident.value.to_ascii_lowercase()
                }
            }
            _ => String::new(),
        })
        .collect::<Vec<String>>()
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
