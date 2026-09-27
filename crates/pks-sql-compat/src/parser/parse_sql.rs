//! parse_sql 主入口（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::dialect::{depth_guard, PksDialect};
use super::rewrite_partition::{rewrite_order_by_all_in_stmts, strip_partition_clause};
use super::rewrite_partition::{matching_paren, split_top_level_commas};

/// 解析 SQL 为 Vec<Statement>
pub fn parse_sql(sql: &str) -> Result<Vec<Statement>, String> {
    // 深度/规模防护（DoS，2026-09-08 黄金曲率实锤）：超深/超长表达式在文本级
    // 拒绝——递归下降解析器爆栈是进程级不可恢复故障，必须前置拦截。
    if let Err(e) = depth_guard(sql) {
        return Err(e);
    }
    // 注意：MySQL 分区 DDL 语义校验（mysql_partition_violation）不在此层——
    // parse_sql 失败会让 route 落 DataFusion 兜底，而 DF 方言同样接受分区
    // 语法（建表照样成功，校验形同虚设，BATCH-20 首轮实证 ok -7）。校验改在
    // 建表执行点（router CreateTable 分支）调用。
    // 三级方言 fallback（plan55 外部语料兼容，2026-09-21 修正 fallback 结构）：
    // PksDialect → MySQL → Generic。
    // 🔴 原缺陷：fallback 只在 `try_with_sql`（tokenize）失败时触发——tokenize
    // 成功但 `parse_statements`（语法）失败时 `?` 直接传播，MySQL 级从未真正
    // 生效过。MySQL `CREATE TABLE ... PARTITION BY KEY (a)` 等形态 tokenize
    // 正常、语法拒收 → 整条 parse_sql 失败 → stmt=None 落 DF 兜底 → DF 自己
    // 的 parser 同样拒收 → 表建不出 → 后续语句 table not found 级联
    // （partition_datatype 等 MySQL 语料实锤）。现改为：任一级"tokenize 或
    // 语法"失败都落下一级；Generic 能解析分区 DDL 进 CreateTable AST（分区
    // 子句由 router 建表时降级——PKS 无分区存储，行为=单表语义）。
    fn parse_with(
        dialect: &dyn sqlparser::dialect::Dialect,
        sql: &str,
    ) -> Result<Vec<Statement>, String> {
        let mut parser = Parser::new(dialect)
            .try_with_sql(sql)
            .map_err(|e| e.to_string())?;
        parser.parse_statements().map_err(|e| e.to_string())
    }

    // DuckDB ORDER BY ALL 改写（AST 层，2026-09-13）：所有 parse_sql 调用方
    // （translator/DF 文本渲染）统一拿到改写后的逐列序号形态。
    let mut stmts = match parse_with(&PksDialect, sql) {
        Ok(stmts) => stmts,
        Err(pg_err) => match parse_with(&MySqlDialect {}, sql) {
            Ok(stmts) => stmts,
            Err(mysql_err) => match parse_with(&sqlparser::dialect::GenericDialect {}, sql) {
                Ok(stmts) => stmts,
                Err(generic_err) => {
                    // 第四级：CREATE TABLE 分区子句剥离降级（plan55 外部语料兼容）。
                    // MySQL `PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN ...)`
                    // 带分区定义列表的形态三方言全拒。CREATE TABLE 语句剥掉分区
                    // 子句（PARTITION BY 起到语句尾，括号平衡扫描确认不撕破列定义）
                    // 后重 parse——列定义部分是标准 SQL，可正常建表；分区语义
                    // 降级为单表（PKS 无分区存储）。非 CREATE TABLE 语句不适用。
                    if let Some(stripped) = strip_partition_clause(sql) {
                        match parse_with(&sqlparser::dialect::GenericDialect {}, &stripped) {
                            Ok(stmts) => stmts,
                            Err(e) => {
                                return Err(format!(
                                    "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err}, Generic-partition-stripped: {e})"
                                ));
                            }
                        }
                    } else {
                        return Err(format!(
                            "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err})"
                        ));
                    }
                }
            },
        },
    };
    rewrite_order_by_all_in_stmts(&mut stmts);
    Ok(stmts)
}
