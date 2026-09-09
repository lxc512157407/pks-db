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

/// 表达式深度防护上限（对齐 DuckDB max_expression_depth=250 量级）。
/// sqlparser 是递归下降解析器，超深表达式（如 6000+ 个 `x+`）会递归爆栈
/// （STATUS_STACK_OVERFLOW 进程直接炸，DuckDB 语料 overflow/expression_tree_depth
/// 实锤 2026-09-08）。括号嵌套深度 + token 规模双门（无括号超长 `x+x+...`
/// 同样爆栈，只有括号门拦不住）。
pub const MAX_EXPR_PAREN_DEPTH: usize = 250;
/// 单语句 token 规模上限（约 250 深度 × 每层 ~3 token 的安全倍数）。
pub const MAX_SQL_TOKENS: usize = 10_000;

/// SQL 文本级预扫描：括号嵌套深度与 token 规模双门（O(n) 单趟、零分配）。
/// 超限返回 Err，不进递归下降解析器——爆栈是不可恢复的进程级故障。
/// 引号内（字符串字面量）不计数。
pub fn depth_guard(sql: &str) -> Result<(), String> {
    let mut depth: usize = 0;
    let mut max_depth: usize = 0;
    let mut tokens: usize = 0;
    let mut in_squote = false;
    let mut in_dquote = false;
    let mut prev = '\0';
    for ch in sql.chars() {
        if in_squote || in_dquote {
            match ch {
                '\'' if in_squote && prev != '\\' => in_squote = false,
                '"' if in_dquote && prev != '\\' => in_dquote = false,
                _ => {}
            }
            prev = ch;
            continue;
        }
        match ch {
            '\'' => in_squote = true,
            '"' => in_dquote = true,
            '(' => {
                depth += 1;
                if depth > max_depth {
                    max_depth = depth;
                }
            }
            ')' => depth = depth.saturating_sub(1),
            c if c.is_whitespace() => {}
            // token 计数：非空白连读段按 1 记（只做规模防护，精确分词无必要）
            c if prev.is_whitespace() || "()',;".contains(prev) => tokens += 1,
            _ => {}
        }
        prev = ch;
    }
    if max_depth > MAX_EXPR_PAREN_DEPTH {
        return Err(format!(
            "Parser Error: Max expression depth limit of {} exceeded (paren nesting {max_depth})",
            MAX_EXPR_PAREN_DEPTH
        ));
    }
    if let Some(chain) = binary_op_chain_len(sql) {
        if chain > MAX_EXPR_PAREN_DEPTH {
            return Err(format!(
                "Parser Error: Max expression depth limit of {} exceeded (binary operator chain {chain})",
                MAX_EXPR_PAREN_DEPTH
            ));
        }
    }
    if tokens > MAX_SQL_TOKENS {
        return Err(format!(
            "Parser Error: SQL statement too large ({tokens} tokens > {MAX_SQL_TOKENS}, expression depth protection)"
        ));
    }
    Ok(())
}

/// 无括号二元运算符链深度（`x + x + x ...` 形态）。
/// 左深递归下降解析树深度 = 操作符数；DuckDB max_expression_depth=250 同语义。
/// 操作符**总数**即树深下界（`a+b+c` 解析为 `(a+b)+c` 每层一个操作符）——
/// 不按"连续出现"计数（操作数间隔是常态，逐操作数重置会把任意左深链数成 1，
/// 2000 层 `x+x+...` 漏拦实锤 2026-09-08）。括号/AND/OR 关键字形态由括号门
/// 与解析器自身覆盖；本门兜无括号算术/连接链。

/// DATE 字面量 + INTERVAL 类型提升转写（2026-09-08，DuckDB/PG 语义对齐）：
/// 标准/PG/DuckDB 语义下 `DATE + INTERVAL` 结果为 TIMESTAMP；DF 内核
/// Date32 + Interval 结果仍为 Date32——亚日 interval（SECOND/MINUTE/HOUR）
/// 的时间部分被静默丢弃（`DATE 'x' + INTERVAL '1' SECOND` 应为次日零点前
/// 一秒，实得 `x` 当日，interval_addition 语料 4 条实锤）。
/// 转写：`DATE '<yyyy-mm-dd>' ± INTERVAL` → `CAST(DATE '...' AS TIMESTAMP) ± INTERVAL`
/// ——先升型再做加法，Date64(Timestamp) + Interval 原生保留时间。
/// 只转写 DATE 字面量形态（保守：列引用类型未知不猜）；无 INTERVAL 关键字
/// 的 SQL 原样返回（零开销快路径）。
pub fn rewrite_date_interval_elevation(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("INTERVAL") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;
    while i < n {
        // 匹配 `DATE '`（大小写不敏感，前边界=非字母数字/行首）
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let date_lit = word_start
            && i + 6 <= n
            && sql[i..i + 4].eq_ignore_ascii_case("DATE")
            && b[i + 4] == b' '
            && b[i + 5] == b'\'';
        if !date_lit {
            let ch = sql[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // 日期字面量：DATE '<yyyy-mm-dd>'（开引号 + 10 字节日期 + 闭引号）
        let lit_start = i;
        let quote1 = i + 5;
        let closing_quote = quote1 + 11; // 10 字节日期后的闭引号位置
        if closing_quote >= n || b[closing_quote] != b'\'' {
            // 形态不符原样拷贝到引号后
            out.push_str(&sql[i..quote1 + 1]);
            i = quote1 + 1;
            continue;
        }
        let date_end = closing_quote + 1; // 闭引号后一位
        // 跳过空白找 ± 操作符
        let mut j = date_end;
        while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
            j += 1;
        }
        let is_add = j < n && (b[j] == b'+' || b[j] == b'-');
        let mut k = j + 1;
        while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
            k += 1;
        }
        let is_interval = k + 8 <= n && sql[k..k + 8].eq_ignore_ascii_case("INTERVAL");
        if !is_add || !is_interval {
            // 非 DATE±INTERVAL 形态：原样拷贝字面量本体
            out.push_str(&sql[lit_start..date_end]);
            i = date_end;
            continue;
        }
        // 改写：DATE '<d>' → CAST(DATE '<d>' AS TIMESTAMP)
        out.push_str("CAST(");
        out.push_str(&sql[lit_start..date_end]);
        out.push_str(" AS TIMESTAMP)");
        // 操作符与 INTERVAL 原样拷贝
        out.push_str(&sql[date_end..k + 8]);
        i = k + 8;
    }
    out
}

fn binary_op_chain_len(sql: &str) -> Option<usize> {
    // SELECT ... FROM 之间（或整句无 FROM）的表达式区内统计二元操作符总数
    let body = sql.split_once(" FROM ").map(|(a, _)| a).unwrap_or(sql);
    let mut ops = 0usize;
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' | '"' => {
                // 跳过字符串字面量
                let quote = ch;
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        chars.next();
                    } else if c == quote {
                        break;
                    }
                }
            }
            '+' | '*' | '/' | '%' => ops += 1,
            '-' => {
                // `--` 行注释跳过；单 `-` 是操作符（负数字面量形态 `(-1)` 有括号门）
                if chars.peek() == Some(&'-') {
                    while let Some(c) = chars.next() {
                        if c == '\n' {
                            break;
                        }
                    }
                } else {
                    ops += 1;
                }
            }
            '|' => {
                // || 字符串连接是一个操作符；单个 | 不计（位或罕见形态留解析器）
                if chars.peek() == Some(&'|') {
                    chars.next();
                    ops += 1;
                }
            }
            _ => {}
        }
    }
    if ops > 0 { Some(ops) } else { None }
}

/// 解析 SQL 为 Vec<Statement>
pub fn parse_sql(sql: &str) -> Result<Vec<Statement>, String> {
    // 深度/规模防护（DoS，2026-09-08 黄金曲率实锤）：超深/超长表达式在文本级
    // 拒绝——递归下降解析器爆栈是进程级不可恢复故障，必须前置拦截。
    if let Err(e) = depth_guard(sql) {
        return Err(e);
    }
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
