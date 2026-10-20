//! PksDialect 方言与深度守卫（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::rewrite_files::binary_op_chain_len;

use super::rewrite_partition::{matching_paren, split_top_level_commas};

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

    /// 开启 `LISTEN`/`UNLISTEN`/`NOTIFY` 解析（plan64 收尾批，PG 兼容）。
    /// SQL 语义挂 ObserverSystem 订阅线：LISTEN 建 push 订阅（通道名即
    /// 订阅键，客户端经 `/dsqp/events/{id}` SSE 拉取）；NOTIFY 向通道投递
    /// 变更事件（data.payload 携带载荷）。
    fn supports_listen_notify(&self) -> bool {
        true
    }

    /// 开启 DuckDB `ORDER BY ALL` / `GROUP BY ALL` 语法（2026-09-13，全库 sweep
    /// 出账 `No field named all` 185 条）。PG 方言默认关——开启后 ALL 进
    /// `OrderByKind::All` AST（不再误解析成列引用），由 [`rewrite_order_by_all`]
    /// 在 parse 后改写为逐列序号。
    fn supports_order_by_all(&self) -> bool {
        true
    }

    /// 开启 `GROUPING SETS`/`CUBE`/`ROLLUP`/空元组 `()` 的 group by 表达式解析
    /// （2026-09-13，grouping_sets 语料 22 条连带）。PG 方言默认关（DuckDB 开）——
    /// 关着时 `GROUP BY (), course, ()` 直接 ParserError，连带同语句的
    /// ORDER BY ALL 转写一并跳过（parse 失败 → 文本原样交 DF → No field named all）。
    fn supports_group_by_expr(&self) -> bool {
        true
    }

    /// 开启 `ALTER COLUMN ... TYPE <t> USING <expr>` 的 USING 解析（plan60 G-02）。
    /// PG 方言默认开、其余方言关——PksDialect 以 PG 为基座，保持开启以承载
    /// 列类型变更的跨族 cast 授权子句。
    fn supports_alter_column_type_using(&self) -> bool {
        true
    }

    /// 开启几何/向量距离操作符 `<->` 的 token 化与解析（pgvector SQL 面）。
    /// 无此前 `<->` 在 tokenizer 层落回 `Lt` → ParserError（pgvector 首基线 22 处）。
    /// 影响面已核 sqlparser 0.62 tokenizer.rs:1560-1663：仅额外放开 5 个几何专属
    /// token（`<->` `<^` `>^` `|&>` `|>>`），标准 SQL 运算符行为不变。
    fn supports_geometric_types(&self) -> bool {
        true
    }

    /// 开启 `<<` / `>>` 移位操作符解析（plan62 F-02①，mysql-mtr func_op/
    /// parser_precedence/func_bitwise_ops 语料 246 条族）。PG 方言默认关——
    /// sqlparser 把该 token 映射为 `PGBitwiseShiftLeft/Right` AST，DF 55
    /// `parse_sql_binary_op` 对这两个变体有映射臂（→ `Operator::BitwiseShift*`，
    /// 整数域 coercion 由 DF 收口），开起来零副作用；不开则 `1 << 2` 解析即炸。
    fn supports_bitwise_shift_operators(&self) -> bool {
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
