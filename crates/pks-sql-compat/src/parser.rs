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
/// MySQL 方言表达式降级改写（BATCH-11 第二批，2026-09-21）。
///
/// 四类 MySQL 特有形态，DF planner 均拒收（文本级改写为等价标准形态）：
/// 1. 位串字面量 `b'1'`/`B'0'`（MySQL BIT 列语义）→ 普通字符串 `'1'`。
///    BIT 列已映射 String 存储（translator 11-🟠-2），字符串形态正好对齐；
///    DF 对 `b'1'` 报 Unsupported Value SingleQuotedByteStringLiteral
///    （mysql-mtr-10pct 语料 547 处）。
/// 2. `EXPLAIN FORMAT=TREE/JSON <stmt>`（MySQL/PG13 语法）→ 剥离 FORMAT=xxx
///    保留 `EXPLAIN <stmt>`（DF 只认裸 EXPLAIN；语料 141 处）。
///    `EXPLAIN ANALYZE FORMAT=TREE` 同理剥 FORMAT 段。
/// 3. `CAST(x AS DATETIME)` → `CAST(x AS TIMESTAMP)`（DF 类型表无 DATETIME
///    名；语料 82 处）。
/// 4. `UCASE(x)`/`LCASE(x)`（MySQL 别名）→ `UPPER(x)`/`LOWER(x)`。
///
/// 4. `UCASE(x)`/`LCASE(x)`（MySQL 别名）→ `UPPER(x)`/`LOWER(x)`。
/// 5. MySQL 双引号字符串字面量 `"1997-12-31 23:59:59"` → 单引号（BATCH-13
///    第四批）：MySQL 默认双引号是字符串（ANSI_QUOTES 未开），DF 按标准
///    SQL 解析为列标识符 → `Schema error: No field named "1997-..."`。
///    保守判定：仅当引号体含空格或冒号（不可能是真实列名）才转，保护
///    标准标识符用法（"my_col" 不动）；体内单引号按 SQL 标准翻倍转义。
///
/// 全部词边界感知（前边界=非字母数字/下划线），字符串字面量内部的
/// `b'1'` 字样不误伤（扫描时跳过引号体）。快路径：不含任何目标关键字时零开销返回。
pub fn rewrite_mysql_dialect_expressions(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("B'")
        && !upper.contains("FORMAT=")
        && !upper.contains("DATETIME")
        && !upper.contains("UCASE(")
        && !upper.contains("LCASE(")
        && !upper.contains("TIME'")
        && !sql.contains('"')
        && !upper.contains("XOR")
    {
        return sql.to_string();
    }
    // 写路径语句不参与 TIME'..' 改写（BATCH-28）：INSERT/UPDATE 的
    // TypedString 由 DSQP 常量提取按列 FieldType 转换（µs 已对齐），改写
    // 成 arrow_cast 反而把好路径降级进 DF。语料 14 条 Time64 错误全在
    // SELECT 比较面（range_types 等）。CAST(x AS TIME) 由转换器改写
    // （DF planner 无 Time 精度分支，见 scripts/mysql_mtr_to_slt.py）。
    let first_word = sql
        .trim_start()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let is_write_path = matches!(first_word.as_str(), "INSERT" | "UPDATE" | "REPLACE");
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;
    while i < n {
        let ch = sql[i..].chars().next().unwrap();
        // 单引号字符串体跳过：内部的 b'/FORMAT=/DATETIME 不改写
        if ch == '\'' {
            out.push(ch);
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    out.push('\\');
                    out.push(b[i + 1] as char);
                    i += 2;
                    continue;
                }
                out.push(b[i] as char);
                let is_close = b[i] as char == '\'';
                i += 1;
                if is_close {
                    break;
                }
            }
            continue;
        }
        // ⑤ MySQL 双引号字符串字面量 → 单引号（体含空格/冒号才转，
        //    防误伤标准 SQL 的双引号标识符）
        if ch == '"' {
            let mut j = i + 1;
            while j < n {
                if b[j] == b'\\' && j + 1 < n {
                    j += 2;
                    continue;
                }
                if b[j] == b'"' {
                    break;
                }
                j += 1;
            }
            if j >= n {
                // 未闭合：原样拷贝剩余部分
                out.push_str(&sql[i..]);
                break;
            }
            let body = &sql[i + 1..j];
            // 判定"不可能是真实列名"：含空格/冒号，或日期形态（YYYY- 前缀，
            // 四位数字开头且含连字符——1997-12-31 类）。
            // BATCH-17 扩展：比较上下文的单词体也转——`fld3="Colombo"` /
            // `LIKE "%cultivation"` 双引号必是字符串（标准 SQL 双引号标识符
            // 不出现在比较运算符/LIKE/IN 右侧）。向前看已产出文本的结尾
            // token：运算符/逗号/开括号/关键字 → 字符串语义。
            let prev_trimmed = out.trim_end();
            let ends_with_keyword = |kw: &str| {
                let up = prev_trimmed.to_ascii_uppercase();
                up.ends_with(kw)
                    && up[..up.len() - kw.len()]
                        .chars()
                        .next_back()
                        .map(|c| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(true)
            };
            let after_comparison = prev_trimmed.ends_with('=')
                || prev_trimmed.ends_with('<')
                || prev_trimmed.ends_with('>')
                || prev_trimmed.ends_with('!')
                || prev_trimmed.ends_with(',')
                || prev_trimmed.ends_with('(')
                || ends_with_keyword("LIKE")
                || ends_with_keyword("IN")
                || ends_with_keyword("THEN")
                || ends_with_keyword("ELSE")
                || ends_with_keyword("WHEN")
                || ends_with_keyword("NOT");
            let is_string_like = body.bytes().any(|c| c == b' ' || c == b':')
                || (body.len() >= 5
                    && body.as_bytes()[..4].iter().all(|c| c.is_ascii_digit())
                    && body.bytes().any(|c| c == b'-'))
                || after_comparison;
            if is_string_like {
                out.push('\'');
                for bc in body.chars() {
                    out.push(bc);
                    if bc == '\'' {
                        out.push('\'');
                    }
                }
                out.push('\'');
            } else {
                out.push('"');
                out.push_str(body);
                out.push('"');
            }
            i = j + 1;
            continue;
        }
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        // ⓪ TIME'..' 类型化字面量 → arrow_cast('..', 'Time64(Microsecond)')
        // （BATCH-28，仅读路径）：DF sqltorel 把 TIME'..' 硬编码
        // Time64(Nanosecond)（datafusion-sql planner.rs:790），PKS 列侧是
        // µs（plan54 D2，arrow_conv.rs:41）——unit 不一致比较/IN 直接
        // type_coercion 报错（range_types.slt 11 条实锤）。arrow_cast 是
        // DF 内置函数，显式 µs 类型与列侧精确对齐，语义等价（同一时间值）。
        if word_start
            && !is_write_path
            && i + 5 <= n
            && b[i..i + 4].eq_ignore_ascii_case(b"TIME")
            && b[i + 4] == b'\''
        {
            let start = i + 5;
            let mut end = start;
            while end < n && b[end] != b'\'' {
                end += 1;
            }
            if end < n {
                // 闭合字面量：'..'（体内单引号翻倍转义）
                let body = &sql[start..end];
                out.push_str("arrow_cast('");
                for bc in body.chars() {
                    out.push(bc);
                    if bc == '\'' {
                        out.push('\'');
                    }
                }
                out.push_str("', 'Time64(Microsecond)')");
                i = end + 1;
                continue;
            }
            // 未闭合：不消费，走默认字符拷贝
        }
        // ① 位串字面量 b'...' / B'...'（词边界；MySQL BIT 列语义）：
        // 全 0/1 字符 → 单引号字符串（与 BIT 列 Bytes 存储对位——直接拷字节
        // 内容；之前 BATCH-11 第二批 BIT→I64 时改为二进制转十进制数字，触发
        // bitcask fast_scan.rs:287 shift overflow，因 V3 仍按 1-bit 协议读
        // 64-bit 整数）。含其他字符 → 普通字符串 '...'。
        // 算术上下文（`0 + b'1'`）的下游会落 Cannot coerce（接受为方言差）。
        if word_start
            && (b[i] == b'b' || b[i] == b'B')
            && i + 2 <= n
            && b[i + 1] == b'\''
        {
            let start = i + 2;
            let mut end = start;
            while end < n && b[end] != b'\'' {
                end += 1;
            }
            let body = &sql[start..end];
            // 词边界右闭括号保护（数字 b 后跟单引号可能是字段名误识别）
            out.push('\'');
            out.push_str(body);
            out.push('\'');
            i = (end + 1).min(n);
            continue;
        }
        // ② EXPLAIN FORMAT=xxx → 剥离 FORMAT=xxx 保留 EXPLAIN
        if word_start && i + 15 <= n && b[i..i + 7].eq_ignore_ascii_case(b"EXPLAIN") {
            // 向后找 FORMAT= 词组（EXPLAIN [ANALYZE] FORMAT=xxx）
            let mut j = i + 7;
            while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
                j += 1;
            }
            // 可选 ANALYZE 词
            if j + 7 <= n && b[j..j + 7].eq_ignore_ascii_case(b"ANALYZE") {
                let mut k = j + 7;
                while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
                    k += 1;
                }
                j = k;
            }
            if j + 7 <= n && b[j..j + 6].eq_ignore_ascii_case(b"FORMAT") {
                let mut k = j + 6;
                while k < n && b[k] == b' ' {
                    k += 1;
                }
                if k < n && b[k] == b'=' {
                    // 跳过 FORMAT=xxx 到下一个空白，再吞掉这段空白（防双空格）
                    let mut m = k + 1;
                    while m < n && b[m] != b' ' && b[m] != b'\t' && b[m] != b'\n' && b[m] != b'\r' {
                        m += 1;
                    }
                    while m < n && (b[m] == b' ' || b[m] == b'\t' || b[m] == b'\n' || b[m] == b'\r')
                    {
                        m += 1;
                    }
                    // 原样输出 EXPLAIN [ANALYZE]（含其后空白原样），跳过 FORMAT=xxx
                    out.push_str(&sql[i..j]);
                    i = m;
                    continue;
                }
            }
        }
        // ③ UCASE(/LCASE( → UPPER(/LOWER(（连括号一起消费，防重复输出 '('）
        if word_start && i + 6 <= n && b[i..i + 5].eq_ignore_ascii_case(b"UCASE") && b[i + 5] == b'('
        {
            out.push_str("UPPER(");
            i += 6;
            continue;
        }
        if word_start && i + 6 <= n && b[i..i + 5].eq_ignore_ascii_case(b"LCASE") && b[i + 5] == b'('
        {
            out.push_str("LOWER(");
            i += 6;
            continue;
        }
        // ④ CAST(x AS DATETIME) → CAST(x AS TIMESTAMP)：AS 后紧跟 DATETIME 且
        //    后边界为 ) 或空白；AS 与 DATETIME 间空白原样保留
        if word_start && i + 2 <= n && b[i..i + 2].eq_ignore_ascii_case(b"AS") {
            let mut j = i + 2;
            while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
                j += 1;
            }
            if j + 8 <= n && b[j..j + 8].eq_ignore_ascii_case(b"DATETIME") {
                let after = if j + 8 < n { b[j + 8] } else { b')' };
                if after == b')' || after == b' ' || after == b'\t' || after == b'\n' || after == b'\r' {
                    out.push_str("AS");
                    out.push_str(&sql[i + 2..j]);
                    out.push_str("TIMESTAMP");
                    i = j + 8;
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    // BATCH-49R：MySQL XOR 是**布尔**运算（布尔列/NULL 语义），DF 的
    // BitXor 只认整数（parser_precedence 39 条 "Cannot infer common type
    // for bitwise operation Boolean BIT_XOR Boolean" 实锤；type_coercion
    // 在规则层之前拒绝——文本层唯一挂点）。布尔异或恒等式改写：
    //   a XOR b  →  ((a) AND (NOT (b))) OR ((NOT (a)) AND (b))
    // 三值逻辑等价（NULL 传播一致）；表达式面无副作用，AND/OR/NOT
    // 重组安全。
    rewrite_boolean_xor(&out)
}

/// 逐层消解布尔 XOR：找词边界 XOR → 取左右操作数 → 恒等式重组 → 递归
/// （操作数原文搬运，新增 AND/OR/NOT 不产 XOR，递归必收敛）。
fn rewrite_boolean_xor(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let mut k = 0usize;
    while k + 3 <= n {
        if bytes[k..k + 3].eq_ignore_ascii_case(b"XOR") {
            let before_ok = k == 0
                || !(bytes[k - 1].is_ascii_alphanumeric() || bytes[k - 1] == b'_');
            let after = k + 3;
            let after_ok = after >= n
                || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
            if before_ok && after_ok {
                if let (Some((ls, le)), Some((rs, re))) =
                    (scan_operand_before(bytes, k), scan_operand_after(bytes, after))
                {
                    let a = sql[ls..le].trim().to_string();
                    let b = sql[rs..re].trim().to_string();
                    let new_expr = format!(
                        "(({}) AND (NOT ({}))) OR ((NOT ({})) AND ({}))",
                        a, b, a, b
                    );
                    let rebuilt = format!("{}{}{}", &sql[..ls], new_expr, &sql[re..]);
                    return rewrite_boolean_xor(&rebuilt);
                }
            }
        }
        k += 1;
    }
    sql.to_string()
}

/// 向左扫描一个操作数：括号配对单元或原子段（标识符/字面量/一元符号/
/// 点），遇 AND/OR/XOR/NOT 关键字与边界符止。
fn scan_operand_before(bytes: &[u8], xor_at: usize) -> Option<(usize, usize)> {
    let mut i = xor_at;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    if i == 0 {
        return None;
    }
    if bytes[i - 1] == b')' {
        let mut depth = 0i32;
        while i > 0 {
            i -= 1;
            match bytes[i] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((i, end));
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    while i > 0 {
        let c = bytes[i - 1];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'\'' {
            i -= 1;
            continue;
        }
        if (c == b'+' || c == b'-') && i >= 2 {
            let prev = bytes[i - 2];
            if !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b')') {
                i -= 1;
                continue;
            }
        }
        break;
    }
    // 尾词若是关键字，归还边界（操作数从词后开始）
    let seg = &bytes[i..end];
    let mut s = String::new();
    for &c in seg {
        if c.is_ascii_alphanumeric() || c == b'_' {
            s.push(c as char);
        } else {
            break;
        }
    }
    let upper = s.to_ascii_uppercase();
    if upper == "AND" || upper == "OR" || upper == "XOR" || upper == "NOT" {
        i = end - s.len();
    }
    if i >= end {
        return None;
    }
    Some((i, end))
}

/// 向右扫描一个操作数：括号配对单元或原子段，可选 NOT/± 前缀。
fn scan_operand_after(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    let mut i = from;
    while i < n && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    if i >= n {
        return None;
    }
    if bytes[i] == b'(' {
        let mut depth = 0i32;
        while i < n {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start, i + 1));
                    }
                }
                _ => {}
            }
            i += 1;
        }
        return None;
    }
    if i + 3 <= n && bytes[i..i + 3].eq_ignore_ascii_case(b"NOT") {
        let after = i + 3;
        if after < n && bytes[after].is_ascii_whitespace() {
            i = after;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
    } else if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
    }
    let atom_start = i;
    while i < n {
        let c = bytes[i];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'\'' {
            i += 1;
            continue;
        }
        break;
    }
    if i > atom_start {
        return Some((start, i));
    }
    None
}

/// MySQL `MATCH (c1[, c2...]) AGAINST ('query' [IN BOOLEAN MODE])` →
/// WHERE 面改写 `match_against(...) > 0`，投影/排序面改写裸 `match_against(...)`。
/// 判据：MATCH...AGAINST 前最近的非空白 token 是 WHERE/AND/OR/ON/`(` 等谓词
/// 上下文 → 补 `> 0`；否则（投影列表/ORDER BY）保持分数表达式。
/// （BATCH-29，28 条 "Unsupported ast node: MatchAgainst"）。sqlparser 能解析
/// （MatchAgainst AST 存在）但 DF sqltorel 不认（not_impl）——文本层改写成
/// UDF 调用绕过 AST 短板（B13 双引号/B16 函数降级同款先例）。语料全部
/// statement ok 块，只求过滤/排序不报错；计分语义见 match_against_udf。
/// 手写词法扫描（同文件 9 个改写函数同款风格，不引入 regex 依赖）。
pub fn rewrite_match_against(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("MATCH") || !upper.contains("AGAINST") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;

    fn word_at(b: &[u8], i: usize, n: usize, w: &[u8]) -> bool {
        i + w.len() <= n && b[i..i + w.len()].eq_ignore_ascii_case(w)
    }
    fn skip_ws(b: &[u8], mut i: usize, n: usize) -> usize {
        while i < n && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r') {
            i += 1;
        }
        i
    }
    fn word_boundary_ok(b: &[u8], i: usize, wlen: usize) -> bool {
        let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let after = i + wlen;
        let after_ok = after >= b.len() || !(b[after].is_ascii_alphanumeric() || b[after] == b'_');
        before_ok && after_ok
    }

    while i < n {
        // 字符串体跳过（引号内的 MATCH 字样不改写）
        if b[i] == b'\'' {
            out.push(b[i] as char);
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    out.push(b[i] as char);
                    out.push(b[i + 1] as char);
                    i += 2;
                    continue;
                }
                out.push(b[i] as char);
                let is_close = b[i] == b'\'';
                i += 1;
                if is_close {
                    break;
                }
            }
            continue;
        }
        // MATCH ... AGAINST (...) → match_against(...)
        if word_at(b, i, n, b"MATCH")
            && word_boundary_ok(b, i, 5)
        {
            let p = skip_ws(b, i + 5, n);
            if p < n && b[p] == b'(' {
                // 找闭括号（列清单不嵌套）
                if let Some(close) = b[p + 1..].iter().position(|&c| c == b')') {
                    let close = p + 1 + close;
                    let cols = &sql[p + 1..close];
                    let a = skip_ws(b, close + 1, n);
                    if word_at(b, a, n, b"AGAINST") && word_boundary_ok(b, a, 7) {
                        let q0 = skip_ws(b, a + 7, n);
                        if q0 < n && b[q0] == b'(' {
                            let v = skip_ws(b, q0 + 1, n);
                            if v < n && b[v] == b'\'' {
                                // 取完整引号串（'' 转义感知）
                                let mut e = v + 1;
                                while e < n {
                                    if b[e] == b'\\' && e + 1 < n {
                                        e += 2;
                                        continue;
                                    }
                                    if b[e] == b'\'' {
                                        // '' 翻倍转义？
                                        if e + 1 < n && b[e + 1] == b'\'' {
                                            e += 2;
                                            continue;
                                        }
                                        break;
                                    }
                                    e += 1;
                                }
                                if e < n {
                                    // e 指向闭引号；向后取模式修饰与闭括号
                                    let m = skip_ws(b, e + 1, n);
                                    let (mode_true, after_close) = if word_at(b, m, n, b"IN")
                                        && word_boundary_ok(b, m, 2)
                                    {
                                        let m2 = skip_ws(b, m + 2, n);
                                        if word_at(b, m2, n, b"BOOLEAN") {
                                            let m3 = skip_ws(b, m2 + 7, n);
                                            if word_at(b, m3, n, b"MODE") {
                                                let m4 = skip_ws(b, m3 + 4, n);
                                                if m4 < n && b[m4] == b')' {
                                                    (true, m4)
                                                } else {
                                                    (false, usize::MAX)
                                                }
                                            } else {
                                                (false, usize::MAX)
                                            }
                                        } else {
                                            (false, usize::MAX)
                                        }
                                    } else if m < n && b[m] == b')' {
                                        (false, m)
                                    } else {
                                        (false, usize::MAX)
                                    };
                                    if after_close != usize::MAX {
                                        let q_lit = &sql[v..=e];
                                        let flag = if mode_true { "true" } else { "false" };
                                        let call = format!(
                                            "match_against({}, {}, {})",
                                            cols.trim(),
                                            q_lit,
                                            flag
                                        );
                                        // 谓词上下文判据：MATCH 前最近的非空白
                                        // token 是 WHERE/AND/OR/ON → 输出 `> 0`
                                        //（DF 拒绝非布尔 filter 谓词）；投影/
                                        // ORDER BY/FORMAT(...) 位置保持分数表达式。
                                        let prev_trimmed = out.trim_end();
                                        let is_predicate_ctx = {
                                            let p = prev_trimmed;
                                            let ends_kw = |kw: &str| {
                                                let up = p.to_ascii_uppercase();
                                                up.ends_with(kw)
                                                    && up[..up.len() - kw.len()]
                                                        .chars()
                                                        .next_back()
                                                        .map(|c| {
                                                            !(c.is_ascii_alphanumeric()
                                                                || c == '_')
                                                        })
                                                        .unwrap_or(true)
                                            };
                                            ends_kw("WHERE")
                                                || ends_kw("AND")
                                                || ends_kw("OR")
                                                || ends_kw("ON")
                                        };
                                        if is_predicate_ctx {
                                            out.push_str(&call);
                                            out.push_str(" > 0");
                                        } else {
                                            out.push_str(&call);
                                        }
                                        i = after_close + 1;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // 默认：拷贝当前字符（ASCII 直接推，多字节安全：按 char 重建）
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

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
            && b[i..i + 4].eq_ignore_ascii_case(b"DATE")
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
        let is_interval = k + 8 <= n && b[k..k + 8].eq_ignore_ascii_case(b"INTERVAL");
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

/// 表函数无别名形态列名对齐（2026-09-09，DuckDB 语料 topn 82 条连坐根因）：
/// DuckDB `range(N)`/`generate_series(N)` 无别名引用时输出列名 = 函数名
/// （`SELECT range FROM range(5)`），DF 同形态输出列名 = `range()`（带括号）——
/// 引用 `range` 直接 Schema error（topn/test_top_n_nulls_small 实锤：
/// `No field named range. Valid fields are "range()"`，CTAS setup 失败连坐
/// 全文件 39 条 query）。
/// 转写：`FROM range(...)`（无别名）→ `FROM range(...) AS __pks_tfn(range)`
/// ——显式列别名把 DF 输出列名钉回 DuckDB 口径。已有别名（`tbl(i)`/`AS t`）不动。
/// 快路径：SQL 不含 range/generate_series 关键字时零开销原样返回。
pub fn rewrite_table_function_column_aliases(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    let has_range = upper.contains("RANGE(") || upper.contains("GENERATE_SERIES(");
    // 快路径只判表函数存在；FROM 检测留给主循环（contains(" FROM ") 会漏掉
    // 换行/行首/`(`紧跟的 FROM 形态，如 `select x\nfrom range(5)`）
    if !has_range {
        return sql.to_string();
    }
    const TFNS: [&str; 2] = ["range", "generate_series"];
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 48);
    let mut i = 0usize;
    // 字符串字面量状态：字面量内不做任何转写（'…FROM range(5)…' 是数据不是 SQL）
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < n {
        let ch = b[i];
        if !in_dquote && ch == b'\'' {
            in_squote = !in_squote;
            out.push(sql[i..].chars().next().unwrap());
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' {
            in_dquote = !in_dquote;
            out.push(sql[i..].chars().next().unwrap());
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            let c = sql[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // 在 `FROM ` / `JOIN ` 词边界后探测表函数名。词边界：关键字前是行首或
        // 非标识符字符（防 `xfrom range` 误命中；FROM/JOIN 前的引用不转写）。
        // JOIN 同形（2026-09-13 扩展）：`t1 JOIN range(5)` 无别名同输出列名错位。
        let word_boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let at_from = word_boundary
            && i + 5 <= n
            && b[i..i + 5].eq_ignore_ascii_case(b"FROM ");
        let at_join = word_boundary
            && i + 5 <= n
            && b[i..i + 5].eq_ignore_ascii_case(b"JOIN ");
        if at_from || at_join {
            out.push_str(&sql[i..i + 5]);
            i += 5;
            // 跳过空白
            while i < n && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r') {
                out.push(b[i] as char);
                i += 1;
            }
            // 探测表函数名（大小写不敏感，后跟 `(`）
            let mut matched: Option<(usize, &str)> = None; // (name_end, fn_name)
            for tf in TFNS {
                let len = tf.len();
                if i + len < n
                    && b[i..i + len].eq_ignore_ascii_case(tf.as_bytes())
                    && b[i + len] == b'('
                {
                    matched = Some((i + len, tf));
                    break;
                }
            }
            let Some((name_end, tf_name)) = matched else {
                continue;
            };
            // 找匹配右括号（range 可带多层参数嵌套；字符串字面量内括号不算）
            let mut depth = 1usize;
            let mut j = name_end + 1;
            let mut in_quote = false;
            while j < n {
                match b[j] {
                    b'\'' => in_quote = !in_quote,
                    b'(' if !in_quote => depth += 1,
                    b')' if !in_quote => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if depth != 0 {
                continue; // 括号不配对：不转写，交给解析器报错
            }
            let close = j + 1; // 右括号后一位
            // 检查后续 token：已有别名（标识符 / AS x / tbl(col)）则不转写。
            // 别名判定（2026-09-13 修正）：读取完整标识符 token 后查非别名
            // 关键字集——原"标识符起始字符即有别名"把 WHERE/ON/GROUP/UNION 等
            // SQL 子句关键字全部误判为别名，`FROM range(1000) WHERE ...` /
            // `JOIN range(5) ON ...` 形态全漏转写（JOIN 扩展测试实锤）。
            let mut k = close;
            while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
                k += 1;
            }
            // 读完整标识符（无符号关键字形态；数字/逗号/分号/EOF 都不是别名）
            let mut tok_end = k;
            while tok_end < n
                && (b[tok_end].is_ascii_alphanumeric() || b[tok_end] == b'_')
            {
                tok_end += 1;
            }
            let tok = sql.get(k..tok_end).unwrap_or("");
            // 子句/连接关键字不是别名（右括号后跟这些词 = 无别名形态）
            const NON_ALIAS_KWS: [&str; 22] = [
                "where", "on", "group", "order", "by", "union", "except", "intersect",
                "limit", "offset", "having", "join", "cross", "left", "right", "inner",
                "outer", "full", "natural", "window", "returning", "for",
            ];
            let tok_lower = tok.to_ascii_lowercase();
            let is_kw = tok_lower.len() == tok.len() && NON_ALIAS_KWS.contains(&tok_lower.as_str());
            // 别名 = 标识符起始但非子句关键字（含 AS x / tbl(i) / LATERAL 形态；
            // 引号标识符 `"x"` 恒为别名）
            let has_alias = k < n
                && (b[k] == b'"'
                    || (tok_end > k && !is_kw));
            if has_alias {
                // 已有别名：原样拷贝
                out.push_str(&sql[i..close]);
                i = close;
                continue;
            }
            // 无别名：插入列别名，把输出列名钉回函数名（DuckDB 口径）
            out.push_str(&sql[i..close]);
            out.push_str(" AS __pks_tfn(");
            out.push_str(tf_name);
            out.push(')');
            i = close;
            continue;
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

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

/// MySQL 分区 DDL 语义校验（BATCH-20，2026-09-21）。
///
/// 语料 pinned（mysql-mtr partition_column.slt 26 条 statement error 块）：
/// MySQL 对 `PARTITION BY RANGE|LIST COLUMNS (keys)` 的建表拒绝三类违规。
/// PKS 分区语义降级单表后这些 CREATE 意外成功 → `statement error` 块的期望
/// 错误未 raise（expected_error_not_raised）+ 表残留 → 后续 CREATE 撞 already
/// exists（两簇合计 118 条）。在 parse_sql 入口做词法级校验，违规 → Err
/// （解析失败 → DF 兜底同样拒收分区语法 → 语句层报错 = pinned 行为，且不建表）。
///
/// 三类违规：
/// 1. **禁型分区键**：RANGE/LIST COLUMNS 键列类型为 FLOAT/DOUBLE/DECIMAL/
///    TEXT 族/BLOB 族/BIT/ENUM/SET/TIME（MySQL 8 规则 + 语料实证 9 例）。
///    TIMESTAMP/DATETIME 在语料里是**允许**的（partition_column 成功案例），
///    故不在禁表。
/// 2. **重复分区键**：键列清单含重复列名（`COLUMNS(a,a)`，语料 4 例）。
/// 3. **MAXVALUE 非末位**：`VALUES LESS THAN (maxvalue, 10)` —— MAXVALUE 只能
///    做分区定义列表的末位值（语料 8 例）。
///
/// 只对 CREATE TABLE + `RANGE|LIST COLUMNS` 形态生效；普通 RANGE/LIST
/// （无 COLUMNS）与 KEY/HASH 分区不校验（语料无 pinned 禁例，保守不动）。
/// 门：仅 CREATE TABLE（get(..12) 防非 ASCII 短串 char 边界 panic；
/// 12 = "CREATE TABLE" 字节数）
pub fn mysql_partition_violation(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    // 门：仅 CREATE TABLE（get(..12) 防非 ASCII 短串 char 边界 panic；
    // 12 = "CREATE TABLE" 字节数）
    match head.get(..12) {
        Some(h) if h.eq_ignore_ascii_case("CREATE TABLE") => {}
        _ => return None,
    }
    let upper = head.to_ascii_uppercase();
    // 定位 PARTITION BY RANGE|LIST COLUMNS
    let pb_idx = upper.find("PARTITION BY")?;
    let after = &upper[pb_idx + 12..];
    let after_trim = after.trim_start();
    // ③a 空/残缺 PARTITION BY：关键字后没有任何分区类型（直接分号或语句尾）
    // ——语料 190 行 `partition by;`
    if after_trim.is_empty() || after_trim.starts_with(';') {
        return Some("empty PARTITION BY clause".into());
    }
    let is_columns = after_trim.starts_with("RANGE COLUMNS") || after_trim.starts_with("LIST COLUMNS");
    if !is_columns {
        return None;
    }
    // 键列清单：COLUMNS 关键字后第一个 (...) ——括号深度感知
    let rest = &sql[pb_idx + 12..];
    let kw_end = rest
        .find(|c: char| c == '(')
        .map(|i| pb_idx + 12 + i)?;
    let keys_close = matching_paren(sql, kw_end)?;
    let keys_src = &sql[kw_end + 1..keys_close];
    let keys: Vec<String> = keys_src
        .split(',')
        .map(|k| k.trim().trim_matches('`').to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    if keys.is_empty() {
        return None;
    }
    // ② 重复键
    let mut seen = std::collections::HashSet::new();
    for k in &keys {
        if !seen.insert(k.clone()) {
            return Some(format!("duplicate partition key column '{k}'"));
        }
    }
    // ① 禁型：从列定义括号取键列类型
    let cols_open = head.find('(')?;
    let cols_close = matching_paren(sql, cols_open)?;
    let cols_src = &sql[cols_open + 1..cols_close];
    for key in &keys {
        // 列定义形态：name TYPE [修饰...]（顶层逗号分隔，括号深度感知）
        for def in split_top_level_commas(cols_src) {
            let mut it = def.split_whitespace();
            let col_name = it.next()?.trim_matches('`').to_ascii_lowercase();
            if col_name != *key {
                continue;
            }
            let type_word = it.next()?.to_ascii_uppercase();
            let type_word = type_word.trim_end_matches('(');
            let base = type_word.split('(').next().unwrap_or(&type_word);
            const FORBIDDEN: &[&str] = &[
                "FLOAT", "DOUBLE", "DECIMAL", "NUMERIC", "TEXT", "TINYTEXT", "MEDIUMTEXT",
                "LONGTEXT", "BLOB", "TINYBLOB", "MEDIUMBLOB", "LONGBLOB", "BIT", "ENUM",
                "SET", "TIME", "JSON", "GEOMETRY",
                // 注意：TIMESTAMP/DATETIME/DATE **不禁**——MySQL 8.0 允许日期时间
                // 族作 RANGE/LIST COLUMNS 键，语料 partition_pruning.slt:2356 有
                // 合法 DATETIME 键 ok 块用例。BATCH-20 首版曾加禁（partition_column
                // error 块 TIMESTAMP 案例），但那是 MySQL 5.x  pinned 行为，误伤
                // 合法面（-3 ok 级联），撤除。5.x pinned 的 TIMESTAMP 案例转挂账。
            ];
            if FORBIDDEN.contains(&base) {
                return Some(format!(
                    "partition key column '{key}' has type {base} not allowed as partition field"
                ));
            }
            break;
        }
    }
    // ③ 分区定义区规则：键清单括号之后
    let defs_src = &sql[keys_close + 1..];
    let up_defs = defs_src.to_ascii_uppercase();
    for marker in ["VALUES LESS THAN (", "VALUES IN ("] {
        let mut search_from = 0usize;
        while let Some(rel) = up_defs[search_from..].find(marker) {
            let abs = search_from + rel;
            let open = abs + marker.len() - 1;
            if let Some(close) = matching_paren(defs_src, open) {
                let vals = split_top_level_commas(&defs_src[open + 1..close]);
                let is_less_than = marker.starts_with("VALUES LESS THAN");
                // ③b NULL 值：仅 VALUES LESS THAN 元组禁 NULL（MySQL 语义——RANGE
                // 边界不能是 NULL；LIST 的 VALUES IN 允许 NULL，语料 217/238/313
                // 行 ok 块实证 `values in (1, 3, 5, 7, 9, NULL)` 合法）。
                // BATCH-20 首版把 IN 也拒了 → 3 个文件建表失败级联（Δok -12）
                if is_less_than {
                    let contains_null = |v: &str| -> bool {
                        let t = v.trim();
                        t.eq_ignore_ascii_case("null")
                    };
                    if vals.iter().any(|v| contains_null(v)) {
                        return Some("NULL value not allowed in VALUES LESS THAN".into());
                    }
                }
                // ③c MAXVALUE 非末位（LESS THAN 元组内）——规则：同一元组内
                // MAXVALUE 之后跟非 MAXVALUE 才算违禁（`(maxvalue, maxvalue)`
                // 合法——MySQL 允许末位分区全 maxvalue）
                if is_less_than {
                    let mut seen_maxvalue = false;
                    for (idx, v) in vals.iter().enumerate() {
                        let is_max = v.trim().eq_ignore_ascii_case("maxvalue");
                        if seen_maxvalue && !is_max {
                            return Some(format!(
                                "MAXVALUE must be the last value in partition definition (position {}/{})",
                                idx + 1,
                                vals.len()
                            ));
                        }
                        if is_max {
                            seen_maxvalue = true;
                        }
                    }
                    // ③d LESS THAN 元组值数必须与键数一致（语料 484 `(10)` vs 2 键）
                    if vals.len() != keys.len() {
                        return Some(format!(
                            "VALUES LESS THAN has {} values but partition has {} key column(s)",
                            vals.len(),
                            keys.len()
                        ));
                    }
                } else {
                    // ③e MAXVALUE 不得出现在 VALUES IN 列表（语料 442/445 行）——
                    // 元素可能是元组 `(maxvalue, maxvalue)`，展层判
                    let contains_maxvalue = |v: &str| -> bool {
                        let t = v.trim();
                        if t.eq_ignore_ascii_case("maxvalue") {
                            return true;
                        }
                        if let Some(op) = t.find('(') {
                            if let Some(cl) = matching_paren(t, op) {
                                return split_top_level_commas(&t[op + 1..cl])
                                    .iter()
                                    .any(|x| x.trim().eq_ignore_ascii_case("maxvalue"));
                            }
                        }
                        false
                    };
                    if vals.iter().any(|v| contains_maxvalue(v)) {
                        return Some("MAXVALUE not allowed in VALUES IN list".into());
                    }
                    // ③f 多键分区 VALUES IN 的每个元素必须是括号元组且值数=键数
                    // （单键分区元素是裸标量，合法；语料 280/310 行）
                    if keys.len() > 1 {
                        for v in &vals {
                            let v = v.trim();
                            if !v.starts_with('(') {
                                return Some(format!(
                                    "VALUES IN element must be a parenthesized tuple for {}-column partition key: {v}",
                                    keys.len()
                                ));
                            }
                            if let Some(op) = v.find('(') {
                                if let Some(cl) = matching_paren(v, op) {
                                    let inner = split_top_level_commas(&v[op + 1..cl]);
                                    if inner.len() != keys.len() {
                                        return Some(format!(
                                            "VALUES IN tuple has {} values but partition has {} key column(s)",
                                            inner.len(),
                                            keys.len()
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            search_from = abs + marker.len();
        }
    }
    None
}

/// 括号配对：给定开括号下标，返回对应闭括号下标（字符串字面量感知）。
fn matching_paren(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut i = open;
    while i < bytes.len() {
        let c = bytes[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
        } else if in_dq {
            if c == b'"' {
                in_dq = false;
            }
        } else {
            match c {
                b'\'' => in_sq = true,
                b'"' => in_dq = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// 顶层逗号切分（括号深度感知，字符串字面量感知）。
fn split_top_level_commas(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
        } else if in_dq {
            if c == b'"' {
                in_dq = false;
            }
        } else {
            match c {
                b'\'' => in_sq = true,
                b'"' => in_dq = true,
                b'(' => depth += 1,
                b')' => depth -= 1,
                b',' if depth == 0 => {
                    parts.push(s[start..i].to_string());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(s[start..].to_string());
    parts
}

/// CREATE TABLE 分区子句剥离（plan55 外部语料兼容，2026-09-21）。
///
/// 语义：找到**顶层**（括号深度 0）的 `PARTITION BY` 关键字，截断到语句尾。
/// 括号深度感知保证只剥表级分区子句——列定义括号内的 `partition` 字样
/// （列名/字符串值）不会被误剥。仅对 CREATE TABLE 语句生效。
pub(crate) fn strip_partition_clause(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    if !head.to_ascii_uppercase().starts_with("CREATE TABLE") {
        return None;
    }
    // 顶层扫描：遇 ( 深、遇 ) 浅；深度 0 处命中 PARTITION BY 词组即截断
    let bytes = sql.as_bytes();
    let mut depth: i32 = 0;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && i + 12 <= bytes.len() => {
                // 字节级比较（避免非 ASCII 多字节字符上 char 切片越界）
                if bytes[i..i + 12].eq_ignore_ascii_case(b"PARTITION BY")
                    && (i == 0
                        || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                {
                    let mut out = sql[..i].trim_end().to_string();
                    if sql[sql.len() - 1..].starts_with(';') {
                        out.push(';');
                    }
                    return Some(out);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// DuckDB `ORDER BY ALL` → 逐列序号（2026-09-13，全库 sweep `No field named all`
/// 185 条根因）。DuckDB 语义 = 按 SELECT 输出列从左到右全部排序（方向/NULLS 修饰
/// 作用于每一列）；DF 55 无此扩展，`ALL` 被解析成列引用报 Schema error。
///
/// 实现：PksDialect 开 `supports_order_by_all` → parse 得 `OrderByKind::All` AST
/// → 改写为 `ORDER BY 1, 2, ..., n`（继承 OrderByOptions）。SELECT * / EXCLUDE
/// 列数未知 → 保守跳过（DF 报错挂台账）。仅顶层 Query（子查询内罕见，保守）。
fn rewrite_order_by_all_in_stmts(stmts: &mut [Statement]) {
    for stmt in stmts {
        if let Statement::Query(q) = stmt {
            rewrite_order_by_all_query(q);
        }
    }
}

/// 对单条 Query 做 ORDER BY ALL 改写，返回是否改写发生。
fn rewrite_order_by_all_query(q: &mut sqlparser::ast::Query) -> bool {
    use sqlparser::ast::{Expr, OrderByExpr, OrderByKind, SelectItem, SetExpr, Value, ValueWithSpan};
    // 列数：从 projection 数。Wildcard/EXCLUDE 列数未知 → 放弃（保守）。
    fn projection_count(body: &SetExpr) -> Option<usize> {
        match body {
            SetExpr::Select(s) => {
                let mut n = 0usize;
                for item in &s.projection {
                    match item {
                        SelectItem::UnnamedExpr(_)
                        | SelectItem::ExprWithAlias { .. }
                        | SelectItem::ExprWithAliases { .. } => n += 1,
                        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => {
                            return None;
                        }
                    }
                }
                Some(n)
            }
            SetExpr::Query(inner) => projection_count(&inner.body),
            SetExpr::SetOperation { left, .. } => projection_count(left),
            _ => None,
        }
    }
    let Some(order_by) = q.order_by.as_mut() else {
        return false;
    };
    let OrderByKind::All(opts) = &order_by.kind else {
        return false;
    };
    let Some(n) = projection_count(&q.body) else {
        return false;
    };
    let opts = opts.clone();
    let exprs: Vec<OrderByExpr> = (1..=n as u64)
        .map(|i| OrderByExpr {
            expr: Expr::Value(ValueWithSpan {
                value: Value::Number(i.to_string(), false),
                span: sqlparser::tokenizer::Span::empty(),
            }),
            options: opts.clone(),
            with_fill: None,
        })
        .collect();
    order_by.kind = OrderByKind::Expressions(exprs);
    true
}

/// 文本级入口：含 `ORDER BY ALL` 的 SQL → parse + AST 改写 + Display 渲染回文本
/// （供 DF 路径消费；改写未发生时原样返回零扰动）。快路径：不含该 token 直接返回。
/// 文本级入口：含 `ORDER BY ALL` 的 SQL → parse（内嵌 AST 改写）+ Display 渲染
/// 回文本（供 DF 路径消费）。快路径：不含该 token 直接返回。
/// 改写未发生（Wildcard 投影列数未知等保守场景）时 AST 仍含 All，渲染输出
/// `ORDER BY ALL` 原样——返回原文保持零扰动（DF 报错挂台账）。
pub fn rewrite_order_by_all(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("ORDER BY ALL") {
        return sql.to_string();
    }
    // 注意：parse_sql 已内嵌 rewrite_order_by_all_in_stmts（见其文档）——此处
    // 拿到的 stmts 已是改写后的 Expressions 形态，仅 Display 渲染回文本。
    let Ok(stmts) = parse_sql(sql) else {
        return sql.to_string();
    };
    let rendered = stmts
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .join(";\n");
    if rendered.to_ascii_uppercase().contains("ORDER BY ALL") {
        // 改写未发生（保守跳过）：返回原文，避免 Display 规范化扰动
        return sql.to_string();
    }
    rendered
}

/// DuckDB `COPY ... TO` 选项方言转写（2026-09-13，DuckDB 语料 COPY ParserError
/// 179 条）。DuckDB 语法：`COPY (SELECT..) TO 'path' (FORMAT CSV, DELIMITER
/// '|', HEADER 0)` / `WITH (FORMAT CSV, ...)`；DF 55 语法：`COPY (SELECT..) TO
/// 'path' STORED AS CSV OPTIONS ('format.has_header' 'false', ...)`——选项块
/// 形态完全不同，DF parser 对 DuckDB 形态报 `Expected: end of statement or ;`。
///
/// 文本级转写（sqlparser 的 Copy AST Display 渲染回 PG 形态 DF 同样不认）：
/// 定位 ` TO '<path>'` 后的可选选项块，拆选项映射 FORMAT/HEADER/DELIMITER/
/// QUOTE/ESCAPE/COMPRESSION，无 DF 映射的选项（ROW_GROUP_SIZE/PARQUET_VERSION
/// 等）宽容丢弃。仅处理 TO 方向（FROM 导入方向不重写）。转写未发生返回原文。
pub fn rewrite_copy_to_dialect(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    // 快路径：非 COPY..TO 语句（词边界粗筛——COPY 是语句首关键字）
    if !(upper.starts_with("COPY ") || upper.starts_with("copy ")) {
        return sql.to_string()
    }
    let b = sql.as_bytes();
    let n = b.len();
    // 找 " TO '"（跳过字符串字面量与括号内的 TO——简化：找首个 " TO '" 且
    // 位于深度 0 括号外。COPY (SELECT a FROM t) TO 'p' —— FROM 后无 '，安全。
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut to_pos: Option<usize> = None;
    let mut in_squote = false;
    while i < n {
        let ch = b[i];
        if in_squote {
            if ch == b'\'' {
                in_squote = false;
            }
            i += 1;
            continue;
        }
        match ch {
            b'\'' => in_squote = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {
                if depth == 0
                    && to_pos.is_none()
                    && i + 5 <= n
                    && b[i..i + 4].eq_ignore_ascii_case(b" TO ")
                    && b[i + 4] == b'\''
                {
                    to_pos = Some(i);
                }
            }
        }
        i += 1;
    }
    let Some(to_pos) = to_pos else {
        return sql.to_string() // COPY..FROM 或形态不识别：不重写
    };
    // 路径字面量：'...'（无转义形态）
    let path_start = to_pos + 5; // " TO '"
    let Some(path_rel) = sql[path_start..].find('\'') else {
        return sql.to_string()
    };
    let after_path = path_start + path_rel + 1;
    // 可选项块：`WITH (` 或 `(`（跳过空白）。分号结尾则无选项块。
    let mut j = after_path;
    while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
        j += 1;
    }
    let has_with = j + 5 <= n && b[j..j + 5].eq_ignore_ascii_case(b"WITH ");
    // 无括号尾缀选项（ncvoter 实锤）：`TO 'x.csv' DELIMITER 'A' HEADER`——
    // DF parser 报 ParserError（Expected: end of statement）。合成括号块
    // 走同一选项解析（与 FROM 侧 synthetic_block 同构）。
    let synthetic_tail = if !has_with && j < n && b[j] != b'(' {
        let tail = sql[j..].trim().trim_end_matches(';').trim();
        let up = tail.to_ascii_uppercase();
        if ["DELIMITER", "DELIM", "SEP", "HEADER", "QUOTE", "ESCAPE", "COMPRESSION", "FORMAT"]
            .iter()
            .any(|kw| up.starts_with(kw))
        {
            Some(tail.to_string())
        } else {
            None
        }
    } else {
        None
    };
    let block_start = if has_with {
        let k = j + 5;
        if k < n && b[k] == b'(' {
            k
        } else {
            return sql.to_string()
        }
    } else if let Some(tail) = &synthetic_tail {
        // 借用：合成块不参与下方 block_start..block_end 扫描——直接在此消费
        //（重放与括号块同款逻辑太长；简单法：重写 sql 再走一次？不行。
        // 实操：把 tail 当 block，跳过扫描）
        usize::MAX
    } else if j < n && b[j] == b'(' {
        j
    } else {
        return sql.to_string() // 无选项块：DF 原生支持 COPY..TO，不重写
    };
    // 选项块结束：配对右括号（字面量感知）
    let mut depth2 = 0i32;
    let mut k2 = block_start;
    let mut in_squote2 = false;
    let mut block_end = None;
    while k2 < n {
        let ch = b[k2];
        if in_squote2 {
            if ch == b'\'' {
                in_squote2 = false;
            }
            k2 += 1;
            continue;
        }
        match ch {
            b'\'' => in_squote2 = true,
            b'(' => depth2 += 1,
            b')' => {
                depth2 -= 1;
                if depth2 == 0 {
                    block_end = Some(k2);
                    break;
                }
            }
            _ => {}
        }
        k2 += 1;
    }
    // 括号扫描哨兵：synthetic（usize::MAX）时扫描器必然产 None——合法路径
    let block_end = match block_end {
        Some(e) => e,
        None if block_start == usize::MAX => usize::MAX,
        None => return sql.to_string(),
    };
    // 拆选项（顶层逗号，字面量感知）
    let block_owned: String;
    let synthetic_mode = block_start == usize::MAX;
    let block: &str = if synthetic_mode {
        block_owned = synthetic_tail.clone().unwrap_or_default();
        &block_owned
    } else {
        &sql[block_start + 1..block_end]
    };
    let mut opts_raw: Vec<String> = Vec::new();
    // synthetic 尾缀形态（DuckDB 无括号选项）= KEY value 序列，值可带引号
    //（`DELIMITER 'A' HEADER`——按空格或逗号预切都会把 KEY 与值/引号拆散，
    // ncvoter 实锤空切得 [DELIMITER, 'A', HEADER]）。关键字感知分段：
    // 已知选项关键字出现处开新段，值随段直到下一关键字。
    if synthetic_mode {
        const KEYS: &[&str] = &[
            "DELIMITER", "DELIM", "SEP", "HEADER", "QUOTE", "ESCAPE", "COMPRESSION", "FORMAT",
        ];
        let up = block.to_ascii_uppercase();
        let mut starts: Vec<usize> = Vec::new();
        for kw in KEYS {
            let mut from = 0usize;
            while let Some(rel) = up[from..].find(kw) {
                let at = from + rel;
                let boundary_before =
                    at == 0 || matches!(up.as_bytes()[at - 1], b' ' | b',');
                let after = at + kw.len();
                let boundary_after =
                    after >= up.len() || matches!(up.as_bytes()[after], b' ' | b',' | b'=');
                if boundary_before && boundary_after {
                    starts.push(at);
                }
                from = at + kw.len();
            }
        }
        starts.sort_unstable();
        starts.dedup();
        for (i, &st) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(block.len());
            let seg = block[st..end].trim().trim_end_matches(',').trim();
            if !seg.is_empty() {
                opts_raw.push(seg.to_string());
            }
        }
    } else {
        let mut cur = String::new();
        let mut sq = false;
        for c in block.chars() {
            if c == '\'' {
                sq = !sq;
                cur.push(c);
            } else if c == ',' && !sq {
                opts_raw.push(cur.trim().to_string());
                cur = String::new();
            } else {
                cur.push(c);
            }
        }
        if !cur.trim().is_empty() {
            opts_raw.push(cur.trim().to_string());
        }
    }
    // 选项映射 → DF OPTIONS 键值
    let mut stored_as: Option<String> = None;
    let mut df_opts: Vec<(String, String)> = Vec::new();
    let mut header_seen = false;
    for opt in &opts_raw {
        // 形态 KEY value / KEY = value / KEY=value
        let norm = opt.trim_start_matches('=').trim().to_string();
        let (key, val) = match norm.split_once(|c: char| c == ' ' || c == '=') {
            Some((k, v)) => (k.trim().to_ascii_uppercase(), v.trim().trim_matches('\'').to_string()),
            None => (norm.to_ascii_uppercase(), String::new()),
        };
        match key.as_str() {
            "FORMAT" => stored_as = Some(val.to_ascii_uppercase()),
            "HEADER" => {
                // DuckDB HEADER 0 = 无表头；DF 'format.has_header' 布尔字符串。
                // （2026-09-13 实锤 DuckDB COPY TO 默认写 header——无 HEADER 选项
                // 的期望值首行是列名，见 write_header_default.test）
                header_seen = true;
                let has = val.trim() != "0";
                df_opts.push(("format.has_header".into(), has.to_string()));
            }
            "DELIMITER" | "DELIM" | "SEP" => {
                // 转义序列还原（write_header_default 实锤）：DuckDB `DELIMITER
                // '\t'` 的值是反斜杠+t 两字符，DF parse_value_options 按 u8 解析
                // 失败——转写时还原为真实控制字符。
                let v = val
                    .replace("\\t", "\t")
                    .replace("\\n", "\n")
                    .replace("\\r", "\r");
                df_opts.push(("format.delimiter".into(), v));
            }
            "QUOTE" => {
                df_opts.push(("format.quote".into(), val));
            }
            "ESCAPE" => {
                df_opts.push(("format.escape".into(), val));
            }
                "COMPRESSION" => {
                df_opts.push(("format.compression".into(), val.to_ascii_lowercase()));
            }
            "PARTITION_BY" | "PARTITION" => {
                // DF 原生支持 PARTITION BY，不映射到 OPTIONS，直接保留在输出中
                // 这里不做处理，让 DF 原生解析
            }
            // 无 DF 映射的 DuckDB 专有选项：宽容丢弃
            _ => {}
        }
    }
    // WITH (选项) 无 FORMAT 的形态（write_header_default 实锤）：DF 对 `WITH (`
    // 报 ParserError（Expected HEADER）——必须重写掉 WITH 块。无 FORMAT 信息时
    // 按扩展名推断（.csv/.tsv → CSV 等），推断不出保守放弃。
    let format = match stored_as {
        Some(f) => f,
        None => {
            // 路径切片剥掉尾部闭引号（after_path 指向闭引号之后）——带引号切片
            // 使 ends_with 全 false，WITH 形态的扩展名推断整体失效（tsv 实锤）
            let path_lower = sql[path_start..after_path - 1].to_ascii_lowercase();
            if path_lower.ends_with(".csv") || path_lower.ends_with(".tsv") {
                "CSV".to_string()
            } else if path_lower.ends_with(".parquet") || path_lower.ends_with(".pq") {
                "PARQUET".to_string()
            } else if path_lower.ends_with(".json") || path_lower.ends_with(".ndjson") {
                "JSON".to_string()
            } else if path_lower.ends_with(".arrow") || path_lower.ends_with(".feather") {
                "ARROW".to_string()
            } else {
                return sql.to_string()
            }
        }
    };
    let source = &sql[..to_pos];
    let path = &sql[path_start - 1..after_path]; // 含引号
    let mut out = format!("{source} TO {path} STORED AS {format}");
    // DuckDB COPY TO CSV 默认写 header（write_header_default 实锤：无 HEADER
    // 选项时期望文件首行是列名）——DF 写端默认无 header，显式补 true。
    if format == "CSV" && !header_seen && !df_opts.iter().any(|(k, _)| k == "format.has_header")
    {
        df_opts.push(("format.has_header".into(), "true".into()));
    }
    if !df_opts.is_empty() {
        let opts: Vec<String> = df_opts
            .iter()
            .map(|(k, v)| format!("'{k}' '{v}'"))
            .collect();
        out.push_str(&format!(" OPTIONS ({})", opts.join(", ")));
    }
    out
}

/// DuckDB `COPY ... FROM` 选项方言转写（2026-09-14）。
/// DF 55 sqlparser 不支持 COPY FROM 语法，需要转写为 INSERT + 表函数。
///
/// 转换逻辑：
/// - `COPY t FROM 'x.arrow' (FORMAT ARROW)` → `INSERT INTO t SELECT * FROM read_arrow('x.arrow')`
/// - `COPY t FROM 'x.parquet' (FORMAT PARQUET)` → `INSERT INTO t SELECT * FROM read_parquet('x.parquet')`
/// - `COPY t FROM 'x.csv' (FORMAT CSV)` → `INSERT INTO t SELECT * FROM read_csv('x.csv', ...)`
///
/// 支持的格式：arrow, parquet, csv, json
/// 支持的选项：FORMAT, DELIMITER, HEADER, QUOTE, ESCAPE, COMPRESSION
pub fn rewrite_copy_from_dialect(sql: &str) -> String {
    let sql = sql.trim();
    let upper = sql.to_ascii_uppercase();
    let n = sql.len();

    // 快路径：必须以 COPY 开头
    if !upper.starts_with("COPY ") {
        return sql.to_string();
    }

    // 找 " FROM '"（COPY t FROM 'path' 形态）
    // 关键：排除 "COPY (SELECT ... FROM ...)" 子查询形态
    // 正确形态：COPY <table> FROM '<path>'
    // 错误形态：COPY (SELECT ...) FROM ...
    let from_keyword = match upper.find(" FROM '") {
        Some(pos) => {
            // 修复 2026-09-17: pos 来自大写字符串的字节偏移，但切片用原始 sql。
            // 如果 sql 含有多字节字符（如中文、希腊字符），大写后字节位置不再对齐。
            // 必须验证字符边界，否则切在多字节字符中间会 panic。
            if !sql.is_char_boundary(pos) || pos == 0 || !sql.is_char_boundary(pos - 1) {
                return sql.to_string();
            }
            let before_from = &sql[pos - 1..pos];
            // 表名和 FROM 之间必须有空格，比如 "COPY t FROM" 或 "COPY my_table FROM"
            // 排除 "COPY ) FROM" 这种子查询结尾
            if before_from == ")" {
                return sql.to_string();
            }
            // 排除 COPY INTO xxx FROM ... (Snowflake)
            let prev_word_start = sql[..pos - 1].rfind(' ').map(|p| p + 1).unwrap_or(0);
            let prev_word = &sql[prev_word_start..pos - 1].to_uppercase();
            if prev_word == "INTO" {
                return sql.to_string();
            }
            pos
        }
        None => return sql.to_string(),
    };

    let b = sql.as_bytes();

    // 找到 FROM 后的路径字面量
    let path_start = from_keyword + 7; // " FROM '"
    if path_start >= n || b[path_start - 1] != b'\'' {
        return sql.to_string();
    }

    // 找到路径结束位置：进入扫描时已在开引号内（path_start-1 已验证），
    // 故 in_squote 初始为 true——首个闭引号即路径终点。
    let mut path_end = path_start;
    let mut in_squote = true;
    let mut path_end_quote = None;
    while path_end < n {
        let ch = b[path_end];
        if in_squote {
            if ch == b'\'' {
                if path_end + 1 < n && b[path_end + 1] == b'\'' {
                    // 转义的单引号，继续
                    path_end += 2;
                    continue;
                }
                in_squote = false;
                path_end_quote = Some(path_end);
                break;
            }
        } else {
            if ch == b'\'' {
                in_squote = true;
            }
        }
        path_end += 1;
    }

    let Some(quote_pos) = path_end_quote else {
        return sql.to_string();
    };

    let file_path = &sql[path_start..quote_pos];

    // 分析选项块（在路径后面）
    let after_path = quote_pos + 1;
    let mut format = detect_format_from_path(file_path);
    // 可映射进 query 串的选项对（CSV；与 UDTF 契约键名一致）
    let mut query_pairs: Vec<(String, String)> = Vec::new();
    // DuckDB COPY FROM 语义（ncvoter 实锤）：无 HEADER 选项 = header=false
    //（数据首行即数据；read_csv UDTF 嗅探默认会把全文本首行误判表头吃一行）。
    // 显式 HEADER 选项在解析时覆盖此默认。
    let mut header_explicit = false;

    // 查找选项块
    let mut j = after_path;
    while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
        j += 1;
    }

    // 解析选项块：只消费 FORMAT（显式格式声明优先于扩展名推断）。
    // 其余选项（HEADER/DELIMITER/QUOTE/ESCAPE/COMPRESSION）识别后宽容丢弃——
    // read_csv 侧 DF planner 对命名参数按列等值表达式解析（实锤炸点），
    // 路径读得到是硬需求，选项语义差距与 read_csv_table_fn 同款挂账。
    // 无括号尾缀形态（ncvoter 语料实锤）：`FROM 'x.csv' DELIMITER '<TAB>'`——
    // 选项裸跟路径后。合成 `( ... )` 字符串后与括号块走同一解析。
    let synthetic_block: Option<String> = if j < n && b[j] != b'(' {
        let tail = sql[j..].trim().trim_end_matches(';').trim();
        let up = tail.to_ascii_uppercase();
        if ["DELIMITER", "DELIM", "SEP", "HEADER", "NULL", "QUOTE", "SKIP", "COMPRESSION"]
            .iter()
            .any(|kw| up.starts_with(kw))
        {
            Some(format!("({tail})"))
        } else {
            None
        }
    } else {
        None
    };
    if let Some(sb) = &synthetic_block {
        let block = sb.trim_start_matches('(').trim_end_matches(')');
        let opts_raw = split_top_level_args(block)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        for opt in &opts_raw {
            let norm = opt.trim_start_matches('=').trim().to_string();
            let Some((k, v)) = norm.split_once(|c: char| c == ' ' || c == '=') else {
                header_explicit = true;
                    if norm.eq_ignore_ascii_case("HEADER") {
                    query_pairs.push(("header".into(), "true".into()));
                }
                continue;
            };
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('\'').to_string();
            let encodable = |v: &str| !v.is_empty();
            match key.as_str() {
                "HEADER" => {
                    header_explicit = true;
                    query_pairs.push((
                        "header".into(),
                        if val == "0" || val.eq_ignore_ascii_case("false") {
                            "false".into()
                        } else {
                            "true".into()
                        },
                    ));
                }
                "DELIMITER" | "DELIM" | "SEP" => {
                    // 真实分隔字符（含 TAB/'|'）直接进值——UDTF unescape/percent 已兼容
                    if encodable(&val) {
                        query_pairs.push(("delimiter".into(), val));
                    }
                }
                "SKIP" => query_pairs.push(("skip".into(), val)),
                "NULL" => query_pairs.push(("null".into(), val)),
                _ => {}
            }
        }
    }
    if j < n && b[j] == b'(' {
        let block_start = j;
        let mut depth = 0;
        let mut in_squote2 = false;
        let mut block_end = None;
        let mut k = block_start;
        while k < n {
            let ch = b[k];
            if in_squote2 {
                if ch == b'\'' {
                    in_squote2 = false;
                }
                k += 1;
                continue;
            }
            match ch {
                b'\'' => in_squote2 = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        block_end = Some(k);
                        break;
                    }
                }
                _ => {}
            }
            k += 1;
        }

        if let Some(end) = block_end {
            let block = &sql[block_start + 1..end];
            // 字面量感知顶层逗号切分（选项值可含引号内逗号）
            let opts_raw = split_top_level_args(block)
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();

            for opt in &opts_raw {
                let norm = opt.trim_start_matches('=').trim().to_string();
                let Some((k, v)) = norm.split_once(|c: char| c == ' ' || c == '=') else {
                    // 无值布尔形态：HEADER（= true）
                    if norm.eq_ignore_ascii_case("HEADER") {
                        header_explicit = true;
                        query_pairs.push(("header".into(), "true".into()));
                    }
                    continue;
                };
                let key = k.trim().to_ascii_uppercase();
                // trim 后为空但原值非空 = 纯空白字面量（DELIMITER '<TAB>'
                // ncvoter 语料实锤）——保留原值，trim 会把合法单字符空白值
                // （TAB/空格分隔符）抹成空串导致整个选项被 encodable 拒绝丢弃
                let val_trimmed = v.trim();
                let val = if val_trimmed.is_empty() && !v.is_empty() {
                    v
                } else {
                    val_trimmed
                };
                let val = val.trim_matches('\'').to_string();
                // 可编码值：非空且不含 query 串结构符
                let encodable =
                    |v: &str| !v.is_empty() && !v.chars().any(|c| matches!(c, '\'' | '&' | '?' | '#' | '%'));
                match key.as_str() {
                    "FORMAT" => format = val.to_ascii_uppercase(),
                    // AUTO_DETECT FALSE：DuckDB 语义 = 不嗅探 header/类型，全按
                    // 列数读（abac 语料：单行无换行数据，嗅探会把唯一行当
                    // header 吃掉 → 0 行）。透传 UDTF，header 未显式时 false。
                    "AUTO_DETECT" | "AUTO_DETECT_SCHEMA" => {
                        if val == "0" || val.eq_ignore_ascii_case("false") {
                            query_pairs.push(("auto_detect".into(), "false".into()));
                        }
                    }
                    "HEADER" => {
                        header_explicit = true;
                        query_pairs.push((
                            "header".into(),
                            if val == "0" || val.eq_ignore_ascii_case("false") {
                                "false".into()
                            } else {
                                "true".into()
                            },
                        ));
                    }
                    "DELIMITER" | "DELIM" | "SEP" => {
                        // `\t` 两字符原样透传——UDTF unescape_char 还原
                        if encodable(&val) {
                            query_pairs.push(("delimiter".into(), val));
                        }
                    }
                    "QUOTE" if encodable(&val) => query_pairs.push(("quote".into(), val)),
                    "ESCAPE" if encodable(&val) => query_pairs.push(("escape".into(), val)),
                    "NULL" if encodable(&val) => query_pairs.push(("null".into(), val)),
                    "SKIP" => query_pairs.push(("skip".into(), val)),
                    "COMPRESSION" if encodable(&val) => {
                        query_pairs.push(("compression".into(), val.to_ascii_lowercase()))
                    }
                    // 其余选项（NULL/FORCE_NOT_NULL/...）宽容丢弃
                    _ => {}
                }
            }
        }
    }

    // 根据格式选择表函数。四种文件格式（arrow/parquet/csv/json）均有本仓 UDTF
    // ——DF 55 有 FileFormat 的格式全部可 COPY FROM SQL 导入。
    // 未知扩展名兜底 CSV（DuckDB COPY FROM 默认 CSV；compression_flag 语料
    // 实锤：`.gzz` 故意 typosquat 扩展名靠 COMPRESSION 选项声明——放弃转写
    // 会让 DF 对 DuckDB 选项形态报 ParserError 连坐整文件）
    let table_fn = match format.as_str() {
        "ARROW" => "read_arrow",
        "PARQUET" => "read_parquet",
        "JSON" | "NDJSON" => "read_json",
        _ => "read_csv",
    };

    // 构建表函数调用（表名 = COPY 与 FROM 之间的标识符，可含 schema 前缀）
    let table_name = sql[4..from_keyword].trim().to_string();

    // CSV 可映射选项编码进路径 query 串（UDTF 契约 `'p?header=0&delim=|'`，
    // 见 read_csv_table_fn 模块头）——UDTF 显式参数优先于嗅探
    let mut args = file_path.to_string();
    if !query_pairs.is_empty() && table_fn == "read_csv" {
        args.push('?');
        args.push_str(
            &query_pairs
                .iter()
                .map(|(k, v)| format!("{k}={}", percent_encode(v)))
                .collect::<Vec<_>>()
                .join("&"),
        );
    }

    format!("INSERT INTO {table_name} SELECT * FROM {table_fn}('{args}')")
}

/// 从文件路径检测格式
fn detect_format_from_path(path: &str) -> String {
    let lower = path.to_lowercase();
    if lower.ends_with(".arrow") || lower.ends_with(".feather") {
        "ARROW".to_string()
    } else if lower.ends_with(".parquet") || lower.ends_with(".pq") {
        "PARQUET".to_string()
    } else if lower.ends_with(".csv") || lower.ends_with(".tsv") || lower.ends_with(".txt") {
        "CSV".to_string()
    } else if lower.ends_with(".json") || lower.ends_with(".ndjson") {
        "JSON".to_string()
    } else {
        String::new()
    }
}

/// `read_csv`/`read_csv_auto` 命名参数转写（2026-09-13 剥离版；2026-09-14 改
/// query 串编码）。DF planner 把表函数命名参数（`buffer_size=65536`）按**列
/// 等值表达式**解析（列名不传给 UDTF，直接 `No field named buffer_size` 炸在
/// planner 层）——UDTF 无法收命名参数。本转写保留首个路径参数，其余命名参数
/// 编码进路径 query 串（`read_csv('p.csv', header = 0)` →
/// `read_csv('p.csv?header=0')`，UDTF 侧解析契约见 read_csv_table_fn 模块头）；
/// 无法安全编码（值含引号/结构符）的选项维持剥离。
///
/// 保守边界：仅当首参是字符串字面量且函数名匹配时才处理；数组路径
/// （`read_csv(['a.csv','b.csv'])`）保留首元素展开（DF ListingTableUrl 单路径）。
pub fn rewrite_read_csv_args(sql: &str) -> String {
    // 快路径：无 read_csv 调用直接返回
    let up_fast = sql.to_ascii_uppercase();
    if !up_fast.contains("READ_CSV") && !up_fast.contains("SNIFF_CSV") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    // 引号状态（跨调用维护——read_csv('...') 内部还有字符串参数）
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < n {
        let ch = b[i];
        if !in_dquote && ch == b'\'' && !in_squote {
            in_squote = true;
            out.push('\'');
            i += 1;
            continue;
        }
        if in_squote && ch == b'\'' {
            in_squote = false;
            out.push('\'');
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' && !in_dquote {
            in_dquote = true;
            out.push('"');
            i += 1;
            continue;
        }
        if in_dquote && ch == b'"' {
            in_dquote = false;
            out.push('"');
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            out.push(ch as char);
            i += 1;
            continue;
        }
        // 词边界后探测 read_csv / read_csv_auto——函数名后允许空白再 '('
        //（`read_csv_auto ('x', ...)` 空格形态，test_type_candidates 实锤：
        // 不匹配则命名参数漏剥照样炸 planner "No field named ..."）
        let at_word_start = i == 0
            || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let mut matched_len = 0usize;
        if at_word_start && i + 13 <= n && b[i..i + 13].eq_ignore_ascii_case(b"read_csv_auto")
        {
            matched_len = 13;
        } else if at_word_start && i + 9 <= n && b[i..i + 9].eq_ignore_ascii_case(b"sniff_csv")
        {
            matched_len = 9;
        } else if at_word_start && i + 8 <= n && b[i..i + 8].eq_ignore_ascii_case(b"read_csv")
        {
            matched_len = 8;
        }
        if matched_len > 0 {
            // 词尾须是边界（防 read_csv_auto2 / read_csvx 误匹配）
            let after = i + matched_len;
            if after < n && (b[after].is_ascii_alphanumeric() || b[after] == b'_') {
                matched_len = 0;
            }
        }
        if matched_len > 0 {
            let fn_name = &sql[i..i + matched_len];
            // 跳过函数名与 '(' 之间的空白
            let mut open = i + matched_len;
            while open < n && b[open].is_ascii_whitespace() {
                open += 1;
            }
            if open >= n || b[open] != b'(' {
                // 函数名后不是括号（标识符上下文）：原样拷贝
                out.push_str(&sql[i..i + matched_len]);
                i += matched_len;
                continue;
            }
            // 配对右括号（字面量感知）
            let mut depth = 0i32;
            let mut j = open;
            let mut sq = false;
            let mut close = None;
            while j < n {
                let cj = b[j];
                if sq {
                    if cj == b'\'' {
                        sq = false;
                    }
                    j += 1;
                    continue;
                }
                match cj {
                    b'\'' => sq = true,
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let Some(close) = close else {
                // 括号不配对：原样拷贝，交给解析器报错
                out.push_str(&sql[i..i + matched_len]);
                i += matched_len;
                continue;
            };
            let inner = &sql[open + 1..close];
            let mut args_iter = split_top_level_args(inner).into_iter();
            // 取首参（顶层逗号前；字面量感知）
            let first_arg = args_iter.next().unwrap_or_default().trim().to_string();
            // 数组路径形态：['a.csv', 'b.csv', ...] 保留**全部**元素展开成
            // 位置参数（UDTF 逐路径读取；此前只取首元素——glob/list_view 语料
            // 实锤：多文件只读第一个，行数少报 mismatch）
            let array_elems: Option<Vec<String>> = if first_arg.starts_with('[') {
                let inner_arr = first_arg
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_string();
                Some(
                    split_top_level_args(&inner_arr)
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
                        .collect(),
                )
            } else {
                None
            };
            let first_elem = array_elems
                .as_ref()
                .and_then(|v| v.first().cloned())
                .unwrap_or_else(|| first_arg.clone());
            if first_elem.starts_with('\'') {
                // 其余命名参数编码进路径 query 串（UDTF 契约见
                // read_csv_table_fn 模块头：`'p?header=0&delim=|'`）——
                // DF planner 对命名参数按列等值表达式解析直接炸，文本层转写。
                // 无法安全编码（值含引号/分隔符）的选项维持剥离。
                let path_inner: &str = match first_elem
                    .strip_prefix('\'')
                    .and_then(|p| p.strip_suffix('\''))
                {
                    Some(p) => p,
                    None => &first_elem[1..],
                };
                let sep = if path_inner.contains('?') { '&' } else { '?' };
                let mut query = String::new();
                for arg in args_iter {
                    // columns={'col':'TYPE'} 形态：值含引号/结构符，query 串
                    // 安全编码 = 百分号转义（UDTF 侧 percent_decode 还原）
                    if let Some(raw_pair) = object_option_pair(arg.trim()) {
                        if !query.is_empty() {
                            query.push('&');
                        }
                        query.push_str(&raw_pair.0);
                        query.push('=');
                        query.push_str(&percent_encode(&raw_pair.1));
                        continue;
                    }
                    if let Some((k, v)) = named_option_pair(arg.trim()) {
                        if !query.is_empty() {
                            query.push('&');
                        }
                        query.push_str(&k);
                        query.push('=');
                        // 统一百分号转义（dateformat='%m/%d/%Y' 的 % 依赖）
                        query.push_str(&percent_encode(&v));
                    }
                }
                out.push_str(fn_name);
                out.push('(');
                out.push('\'');
                out.push_str(path_inner);
                if !query.is_empty() {
                    out.push(sep);
                    out.push_str(&query);
                }
                out.push('\'');
                // 数组其余元素 → 位置字符串参数
                if let Some(elems) = &array_elems {
                    for e in elems.iter().skip(1) {
                        out.push(',');
                        out.push_str(e);
                    }
                }
                out.push(')');
                i = close + 1;
                continue;
            }
            // 首参非字符串字面量（子查询/列引用等）：不处理
            out.push_str(&sql[i..close + 1]);
            i = close + 1;
            continue;
        }
        out.push(ch as char);
        i += 1;
    }
    out
}

/// DuckDB 裸 FROM 查询转写（2026-09-15，header_detection line 151 实锤）：
/// `FROM t;` ≡ `SELECT * FROM t;`、`FROM t LIMIT 2` ≡ `SELECT * FROM t
/// LIMIT 2`。仅当语句（trim 后）以 FROM 词开头才生效——合法语句动词以 FROM
/// 开头的只有该方言形态。语句体内含顶层 SELECT（`FROM t SELECT a` 的
/// FROM-SELECT 顺序形态）不处理，保守原样（挂账）。
/// 裸 `DELETE FROM t`（无 WHERE）→ `TRUNCATE TABLE t`（第 58 轮，ncvoter 实锤）。
///
/// pks_provider.delete_from 的第四刀护栏（2026-09-06，防 optimizer 吞 WHERE
/// 后误删）对 filters=[] 一律删 0 行——DuckDB 语义的裸 DELETE FROM 是全删，
/// 被护栏误伤（SLT ncvoter：DELETE 后 SELECT * 期望 0 行 got 10 行）。
/// 转写层可看到原始 SQL：无 WHERE 的裸 DELETE 明确是用户意图，转 TRUNCATE
/// 走专门全删入口；带 WHERE 的 DELETE 不动（guard 语义保留）。
pub fn rewrite_bare_delete_to_truncate(sql: &str) -> String {
    let t = sql.trim().trim_end_matches(';').trim();
    let up = t.to_ascii_uppercase();
    if !up.starts_with("DELETE FROM") {
        return sql.to_string();
    }
    // 有 WHERE / USING / RETURNING 等子句 → 非裸形态，不转
    for kw in [" WHERE ", " USING ", " RETURNING ", "LIMIT"] {
        if up.contains(kw) {
            return sql.to_string();
        }
    }
    let table = t["DELETE FROM".len()..].trim();
    if table.is_empty() || table.contains(' ') {
        // 复合形态（别名/多表）保守不转
        return sql.to_string();
    }
    format!("TRUNCATE TABLE {table}")
}

/// 空 IN 列表：`IN ()` / `NOT IN ()` → 参数位替换为空子查询 `(SELECT NULL WHERE 1=0)`。
///
/// SLT 语料（DuckDB 方言）允许空 IN 列表，语义 = 空集：`x IN ()` 恒 false、
/// `x NOT IN ()` 恒 true（含 x 为 NULL 时；evidence/in2.test 8 条实证）。
/// sqlparser 对空参数列表直接 ParserError "Expected: an expression, found: )"。
/// 改写为 0 行子查询精确保留空集语义（IN 空集 false 与 NULL 语义一致）。
/// 引号感知：字符串字面量/带引号标识符内的 "IN (" 不改写；字节级扫描
///（多字节 UTF-8 不切分，逐字节拷贝）。
pub fn rewrite_empty_in_list(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len() + 24);
    let mut i = 0usize;
    let mut sq = false; // ' 字符串字面量
    let mut dq = false; // " 带引号标识符
    while i < b.len() {
        let c = b[i];
        if c == b'\'' && !dq {
            sq = !sq;
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'"' && !sq {
            dq = !dq;
            out.push(c);
            i += 1;
            continue;
        }
        if sq || dq {
            out.push(c);
            i += 1;
            continue;
        }
        // 候选关键字 IN（词边界：前后均为非标识符字符；字节级比较避免 UTF-8 切片 panic）
        let word_start = i == 0
            || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let word_end = |k: usize| k >= b.len() || !(b[k].is_ascii_alphanumeric() || b[k] == b'_');
        if word_start
            && i + 2 <= b.len()
            && b[i].to_ascii_lowercase() == b'i'
            && b[i + 1].to_ascii_lowercase() == b'n'
            && word_end(i + 2)
        {
            // 跳过空白找 '('
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < b.len() && b[j] == b'(' {
                // 跳过空白找 ')'——全空白即空列表
                let mut k = j + 1;
                while k < b.len() && b[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < b.len() && b[k] == b')' {
                    out.extend_from_slice(&b[i..i + 2]); // 原样输出 IN
                    out.extend_from_slice(b" (SELECT NULL WHERE 1=0)");
                    i = k + 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| sql.to_string())
}

pub fn rewrite_bare_from(sql: &str) -> String {
    let head = sql.trim_start();
    let up = head.to_ascii_uppercase();
    if !up.starts_with("FROM") {
        return sql.to_string();
    }
    // 词边界：FROM 后必须空白（排除 FROMAGE 之类标识符）
    if head.as_bytes().get(4).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        return sql.to_string();
    }
    // 语句体内含顶层 SELECT 词 → FROM-SELECT 顺序形态，不处理
    // （字面量感知扫描；简化：直接词序列扫描，语料形态短小）
    let b = head.as_bytes();
    let mut i = 4usize;
    let mut in_sq = false;
    while i < b.len() {
        let c = b[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_sq = true,
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if head[start..i].eq_ignore_ascii_case("SELECT") {
                    return sql.to_string();
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    // FROM 后是字符串字面量（文件路径）：DuckDB 支持直接查 CSV 文件
    // `FROM 'data.csv'` ≡ `SELECT * FROM read_csv('data.csv')`（decimal 语料
    // 实锤：`select typeof(col_a) FROM 'x.csv'` 直查文件）。转写后走 read_csv
    // UDTF（嗅探 + read_csv_args 转写链全部生效）。
    let after = head[4..].trim_start();
    if after.starts_with('\'') {
        // 取首个字面量（配对闭引号）
        if let Some(close_rel) = after[1..].find('\'') {
            let lit = &after[..close_rel + 2];
            let lower_tail = after[close_rel + 2..].to_ascii_uppercase();
            // 尾部无 SELECT（FROM 'f' [REST] 形态全支持——REST 原样保留）
            let _ = lower_tail;
            // 去引号后再判后缀（'.parquet' 带闭引号时 ends_with 永假）
            let lower_path = lit.trim_matches('\'').to_ascii_lowercase();
            let table_fn = table_fn_for_path(&lower_path);
            return format!("SELECT * FROM {table_fn}({lit}) {}", &after[close_rel + 2..]).trim_end().to_string();
        }
    }
    format!("SELECT * {}", head.trim_end())
}

/// 文件路径字面量 → 对应 read 表函数名（DuckDB 直查文件的类型分派）。
fn table_fn_for_path(lit_lower: &str) -> &'static str {
    if lit_lower.ends_with(".parquet") || lit_lower.ends_with(".pq") {
        "read_parquet"
    } else if lit_lower.ends_with(".json") || lit_lower.ends_with(".ndjson") {
        "read_json"
    } else if lit_lower.ends_with(".arrow") || lit_lower.ends_with(".feather") {
        "read_arrow"
    } else {
        "read_csv"
    }
}

/// 语句中部 `SELECT ... FROM 'file.csv'` → `FROM read_csv('file.csv')`（DuckDB
/// 直查文件语法；test_decimal 语料实锤——语句开头 FROM 的形态由
/// [`rewrite_bare_from`] 处理，此处扫全语句的 FROM 词位）。仅当 FROM 后紧跟
/// 字符串字面量且路径带已知扩展名时改写；字符串字面量内部的 FROM 不受影响
///（quote 感知）。
pub fn rewrite_from_file_literal(sql: &str) -> String {
    // COPY 语句整体跳过：`COPY t FROM 'path.csv'` 的 FROM '路径' 是 COPY FROM
    // 语法本体，改写成 read_csv 会破坏 COPY（test_copy_null 等语料实证）。
    if sql.trim_start().len() >= 4 {
        let head = sql.trim_start();
        if head.as_bytes()[..4].eq_ignore_ascii_case(b"copy")
            && head
                .as_bytes()
                .get(4)
                .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
        {
            return sql.to_string();
        }
    }
    let b = sql.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    let mut sq = false;
    let mut dq = false;
    while i < b.len() {
        let c = b[i];
        if c == b'\'' && !dq {
            sq = !sq;
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'"' && !sq {
            dq = !dq;
            out.push(c);
            i += 1;
            continue;
        }
        if sq || dq {
            out.push(c);
            i += 1;
            continue;
        }
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let word_end = |k: usize| k >= b.len() || !(b[k].is_ascii_alphanumeric() || b[k] == b'_');
        let is_from = b.len() >= i + 4
            && b[i].to_ascii_lowercase() == b'f'
            && b[i + 1].to_ascii_lowercase() == b'r'
            && b[i + 2].to_ascii_lowercase() == b'o'
            && b[i + 3].to_ascii_lowercase() == b'm';
        if word_start && is_from && word_end(i + 4) {
            let mut j = i + 4;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < b.len() && b[j] == b'\'' {
                if let Some(close_rel) = sql[j + 1..].find('\'') {
                    let lit_end = j + 1 + close_rel + 1; // 闭引号后一位
                    let lit = &sql[j..lit_end]; // 含引号
                    // 去引号后再判后缀（'.PARQUET' 带闭引号时 ends_with 永假）
                    let path_inner = lit.trim_matches('\'').to_ascii_lowercase();
                    let table_fn = table_fn_for_path(&path_inner);
                    out.extend_from_slice(&b[i..i + 4]); // 原样输出 FROM（保大小写）
                    out.push(b' ');
                    out.extend_from_slice(table_fn.as_bytes());
                    out.push(b'(');
                    out.extend_from_slice(lit.as_bytes());
                    out.push(b')');
                    i = lit_end;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| sql.to_string())
}

/// 对象值命名参数（`columns = {'col_a': 'DECIMAL'}` / `auto_type_candidates=['BIGINT']`）
/// → 原文 (k, v)（v 含结构原文，调用方 percent 编码）。仅识别 KEY =/空格 { 或 [ 开头形态。
fn object_option_pair(arg: &str) -> Option<(String, String)> {
    let arg = arg.trim();
    let (k, v) = arg.split_once(|c: char| c == '=' || c.is_whitespace())?;
    let k = k.trim();
    let v = v.trim_start().trim_start_matches('=').trim();
    if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    if !(v.starts_with('{') || v.starts_with('[')) {
        return None;
    }
    Some((k.to_ascii_lowercase(), v.to_string()))
}

/// query 串结构符百分号转义（' & ? # % 和空白）。
fn percent_encode(s: &str) -> String {
    const STRUCT: &[u8] = b"'&?#% =	

";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if STRUCT.contains(&b) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// 命名参数 → (k, v)，供 read_csv query 串编码（DuckDB `k = v` / `k v` /
/// `k=v` 三形态）。键须为标识符；值剥单引号后不得含 query 串结构符
///（`'` `&` `?` `#`）——含则无法安全编码，返回 None 维持剥离。
/// `%` 允许：percent_encode 编码为 %25、percent_decode 原样还原
///（dateformat='%m/%d/%Y' 语料依赖）。
fn named_option_pair(arg: &str) -> Option<(String, String)> {
    let arg = arg.trim();
    if arg.is_empty() {
        return None;
    }
    let (k, v) = match arg.split_once('=') {
        Some((k, v)) => (k.trim(), v.trim()),
        None => {
            let mut it = arg.split_whitespace();
            let k = it.next()?;
            let v = it.next()?;
            (k, v)
        }
    };
    if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let v = v.trim_matches('\'');
    if v.is_empty() || v.chars().any(|c| matches!(c, '\'' | '&' | '?' | '#')) {
        return None;
    }
    Some((k.to_string(), v.to_string()))
}

/// 顶层逗号拆分（字面量与括号感知）。
fn split_top_level_args(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut sq = false;
    for c in s.chars() {
        if sq {
            cur.push(c);
            if c == '\'' {
                sq = false;
            }
            continue;
        }
        match c {
            '\'' => {
                sq = true;
                cur.push(c);
            }
            '(' | '[' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                parts.push(cur.clone());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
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
    /// 第 58 轮：COPY TO 无括号选项形态（ncvoter `TO 'x' DELIMITER 'A' HEADER`）
    /// 须转写为 DF 可解析形态（此前原样透传 → DF ParserError）。
    #[test]
    fn copy_to_no_paren_options() {
        let out = rewrite_copy_to_dialect(
            "COPY ncvoters TO 'target/tmp/ncvoter.csv' DELIMITER 'A' HEADER",
        );
        eprintln!("TO-REWRITE: {out}");
        assert!(
            out != "COPY ncvoters TO 'target/tmp/ncvoter.csv' DELIMITER 'A' HEADER"
                && !out.contains("DELIMITER 'A' HEADER"),
            "must be rewritten to DF dialect: {out}"
        );
        assert!(out.contains("'format.delimiter' 'A'"), "delimiter A preserved: {out}");
    }

        /// 第 58 轮（ncvoter 根因锁）：DELIMITER 引号内真 TAB 字符——trim 链不得
    /// 把纯空白字面量抹空导致选项丢弃（此前 v.trim() 把 '<TAB>' 变 '' →
    /// encodable 拒 → DELIMITER 丢失 → UDTF 按逗号分列错）。
    #[test]
    fn tab_delimiter_literal_preserved() {
        let sql = "COPY ncvoters FROM 'F:/data/ncvoter.csv' DELIMITER '	';";
        let out = rewrite_copy_from_dialect(sql);
        assert!(
            out.contains("delimiter=%09") || out.contains("delimiter=%5Ct") || out.contains("delimiter=	"),
            "TAB delimiter must survive rewrite: {out}"
        );
    }


    use super::*;

    // BATCH-44 解析验证：sqlite mismatch 两大根因的 AST 事实核查
    // ① `NOT NULL IS NOT NULL` 的解析树归属（Not(IsNotNull(NULL)) 还是 IsNotNull(Not(NULL))）
    // ② `+col0` 的 UnaryOp{Plus} 形态确认（改写恒等化的输入事实）
    #[test]
    fn b44_probe_not_is_null_and_unary_plus_ast() {
        use sqlparser::ast::{Expr as SE, Statement, UnaryOperator};
        let parse = |sql: &str| {
            let dialect = sqlparser::dialect::GenericDialect {};
            sqlparser::parser::Parser::parse_sql(&dialect, sql)
                .expect("parse fail")
        };
        // ① NOT/IS 优先级
        let stmts = parse("SELECT a FROM t WHERE NOT NULL IS NOT NULL");
        if let Statement::Query(q) = &stmts[0] {
            if let sqlparser::ast::SetExpr::Select(sel) = q.body.as_ref() {
                let w = sel.selection.as_ref().expect("no where");
                eprintln!("B44-PROBE not-is-null tree: {w:#?}");
                match w {
                    SE::UnaryOp { op, .. } => {
                        assert!(matches!(op, sqlparser::ast::UnaryOperator::Not), "expect NOT at root");
                    }
                    other => panic!("unexpected root: {other:?}"),
                }
            }
        }
        // ② 一元加
        let stmts = parse("SELECT a FROM t WHERE (c3) IN (+c0)");
        if let Statement::Query(q) = &stmts[0] {
            if let sqlparser::ast::SetExpr::Select(sel) = q.body.as_ref() {
                let w = sel.selection.as_ref().unwrap();
                eprintln!("B44-PROBE unary-plus tree: {w:#?}");
                let s = format!("{w:#?}");
                assert!(s.contains("Plus"), "expect UnaryOp Plus in tree: {s}");
            }
        }
    }

    // COPY TO 选项方言转写测试（2026-09-13，DuckDB 语料 COPY ParserError 179 条）
    #[test]
    fn test_rewrite_copy_to_dialect() {
        // 基本形态：FORMAT CSV
        let out = rewrite_copy_to_dialect(
            "COPY (SELECT i FROM ints) TO 'target/x.csv' (FORMAT CSV);",
        );
        assert!(
            out.contains("STORED AS CSV") && !out.contains("(FORMAT"),
            "basic csv: {out}"
        );
        // HEADER 0 → format.has_header false
        let out2 = rewrite_copy_to_dialect(
            "COPY (SELECT * from t) TO 'target/csv_file.csv' (FORMAT CSV, DELIMITER '|', HEADER 0)",
        );
        assert!(
            out2.contains("STORED AS CSV") && out2.contains("'format.has_header' 'false'")
                && out2.contains("'format.delimiter' '|'"),
            "header+delim: {out2}"
        );
        // WITH 形态：无 FORMAT 按扩展名推断（.tsv → CSV）并重写掉 WITH 块
        let out3 = rewrite_copy_to_dialect(
            "COPY t TO 'target/t.tsv' WITH (DELIMITER '\\t')",
        );
        eprintln!("DBG-WITH out3={out3}");
        assert!(
            out3.contains("STORED AS CSV") && out3.contains("'format.delimiter'")
                && !out3.contains("WITH ("),
            "with-form ext-inferred: {out3}"
        );
        // PARQUET 直通（无选项映射也带 STORED AS）
        let out4 =
            rewrite_copy_to_dialect("COPY (SELECT 1) TO 'x.pq' (FORMAT PARQUET);");
        assert!(out4.contains("STORED AS PARQUET"), "parquet: {out4}");
        // 非语句首 COPY（列名含 copy）不动
        let plain = "SELECT copy FROM t WHERE x = ' TO '";
        assert_eq!(rewrite_copy_to_dialect(plain), plain);
        // COPY FROM 方向不重写
        let from_sql = "COPY db1.test FROM 'data/test.csv'";
        assert_eq!(rewrite_copy_to_dialect(from_sql), from_sql);
        // 引号内 TO 不误命中
        let tricky = "COPY (SELECT 'x TO y') TO 'p.csv' (FORMAT csv)";
        let out7 = rewrite_copy_to_dialect(tricky);
        assert!(out7.contains("STORED AS CSV"), "quoted TO: {out7}");
        // FORMAT ARROW → STORED AS ARROW（DF 55 原生 ArrowFormatFactory 执行）
        let out8 =
            rewrite_copy_to_dialect("COPY t TO 'test.arrow' (FORMAT ARROW);");
        assert!(out8.contains("STORED AS ARROW"), "arrow fmt: {out8}");
        // .arrow 扩展名推断（无 FORMAT，WITH 选项块触发重写路径）
        let out9 = rewrite_copy_to_dialect("COPY t TO 'test.arrow' WITH (COMPRESSION zstd)");
        assert!(out9.contains("STORED AS ARROW"), "arrow ext-inferred: {out9}");
        // .feather 扩展名推断
        let out10 = rewrite_copy_to_dialect("COPY t TO 'test.feather' (FORMAT PARQUET)");
        assert!(out10.contains("STORED AS PARQUET"), "feather ext still infer: {out10}");
    }

    // COPY FROM 选项方言转写测试（2026-09-14）
    #[test]
    fn test_rewrite_copy_from_dialect() {
        // COPY FROM Arrow → INSERT + read_arrow
        let out = rewrite_copy_from_dialect(
            "COPY t FROM 'data.arrow' (FORMAT ARROW)",
        );
        assert!(
            out.contains("INSERT INTO t") && out.contains("read_arrow('data.arrow')"),
            "arrow from: {out}"
        );
        // COPY FROM Parquet → INSERT + read_parquet（UDTF 已建，与 COPY TO 对称）
        let out2 = rewrite_copy_from_dialect(
            "COPY my_table FROM 'data.parquet' (FORMAT PARQUET)",
        );
        assert!(
            out2.contains("INSERT INTO my_table") && out2.contains("read_parquet('data.parquet')"),
            "parquet from: {out2}"
        );
        // COPY FROM CSV → INSERT + read_csv（可映射选项编码进 query 串）
        let out3 = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (FORMAT CSV, DELIMITER '|', HEADER true)",
        );
        assert!(
            out3.contains("INSERT INTO t")
                && out3.contains("read_csv('data.csv?delimiter=|&header=true')"),
            "csv from options encoded: {out3}"
        );
        // 选项透传（2026-09-15）：可映射选项编码进路径 query 串（UDTF 契约）
        let out3b = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (FORMAT CSV, DELIMITER '|', HEADER 0)",
        );
        assert!(
            out3b.contains("read_csv('data.csv?delimiter=|&header=false')"),
            "csv from options encoded: {out3b}"
        );
        // 无值布尔形态 HEADER = true
        let out3c = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (FORMAT CSV, HEADER)",
        );
        // SKIP 选项透传（big_header 语料）
        let out3d = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (DELIMITER '	', HEADER false, SKIP 3)",
        );
        assert!(
            out3d.contains("skip=3") && out3d.contains("header=false"),
            "skip passthrough: {out3d}"
        );
        assert!(
            out3c.contains("read_csv('data.csv?header=true')"),
            "bare header: {out3c}"
        );
        // COPY FROM 自动检测格式（.arrow 扩展名）
        let out4 = rewrite_copy_from_dialect("COPY t FROM 'data.arrow'");
        assert!(out4.contains("read_arrow"), "auto detect arrow: {out4}");
        // schema.table 复合表名
        let out5 = rewrite_copy_from_dialect("COPY db1.test FROM 'data.arrow'");
        assert!(
            out5.contains("INSERT INTO db1.test"),
            "qualified table: {out5}"
        );
        // COPY (SELECT .. FROM ..) TO 子查询形态不误匹配（query 内 FROM ≠ 导入方向）
        let to_query = "COPY (SELECT i FROM ints) TO 'x.arrow' (FORMAT ARROW)";
        assert_eq!(rewrite_copy_from_dialect(to_query), to_query);
        // COPY TO 方向不动
        let to_sql = "COPY t TO 'data.arrow'";
        assert_eq!(rewrite_copy_from_dialect(to_sql), to_sql);
        // COPY INTO（Snowflake 形态）不动
        let into_sql = "COPY INTO foo FROM @~/staged";
        assert_eq!(rewrite_copy_from_dialect(into_sql), into_sql);
    }

    // read_csv 命名参数转写测试（2026-09-13 剥离版；2026-09-14 改 query 串编码）
    #[test]
    fn test_rewrite_read_csv_args() {
        // 命名参数编码进 query 串（buffer_size 无结构符风险，可透传）
        let out = rewrite_read_csv_args(
            "SELECT count(*) FROM read_csv('target/x.csv', buffer_size=65536)",
        );
        assert!(
            out.contains("read_csv('target/x.csv?buffer_size=65536')"),
            "named args encoded: {out}"
        );
        // read_csv_auto 同形：header = 0 → ?header=0（UDTF 显式关 header）
        let out2 = rewrite_read_csv_args(
            "select * from read_csv_auto('target/t.tsv', header = 0)",
        );
        assert!(
            out2.contains("read_csv_auto('target/t.tsv?header=0')"),
            "auto named args: {out2}"
        );
        // DuckDB 空格形态 `header 0` 同样编码
        let out2b = rewrite_read_csv_args(
            "select * from read_csv_auto('target/t.tsv', header 0)",
        );
        assert!(
            out2b.contains("read_csv_auto('target/t.tsv?header=0')"),
            "space form: {out2b}"
        );
        // 函数名与括号间空白 + 对象值选项（percent 编码通道——UDTF 侧
        // percent_decode 还原后解析 columns/candidates）
        let out2c = rewrite_read_csv_args(
            "SELECT * FROM read_csv_auto ('target/t.tsv', auto_type_candidates=['MAP'])",
        );
        assert!(
            out2c.contains("read_csv_auto('target/t.tsv?auto_type_candidates=[%27MAP%27]')"),
            "object opt percent-encoded: {out2c}"
        );
        // columns 显式类型（test_decimal 通道实证）
        let out2d = rewrite_read_csv_args(
            "SELECT * FROM read_csv('d.csv', columns={'col_a': 'DECIMAL'})",
        );
        assert!(
            out2d.contains("columns={%27col_a%27:%20%27DECIMAL%27}"),
            "columns encoded: {out2d}"
        );
        // 词尾防误匹配：read_csv_auto2 / read_csvx 不动
        let not_fn = "SELECT * FROM read_csv_auto2('x')";
        assert_eq!(rewrite_read_csv_args(not_fn), not_fn);
        let not_fn2 = "SELECT * FROM read_csvx('x')";
        assert_eq!(rewrite_read_csv_args(not_fn2), not_fn2);
        // 复杂选项对象（columns={...}）：percent 编码通道透传（UDTF 解析）
        let out3 = rewrite_read_csv_args(
            "select * from read_csv('a.csv', auto_detect=false, columns={'i':'varchar'})",
        );
        assert!(
            out3.contains("read_csv('a.csv?auto_detect=false&columns={%27i%27:%27varchar%27}')"),
            "object args encoded: {out3}"
        );
        // 数组路径：全部元素保留为位置参数（多文件读取）+ 命名参数编码进首路径
        let out4 = rewrite_read_csv_args(
            "SELECT * FROM read_csv(['data/a1.csv', 'data/a2.csv'], union_by_name = true)",
        );
        assert!(
            out4.contains("read_csv('data/a1.csv?union_by_name=true','data/a2.csv')"),
            "array path all elems: {out4}"
        );
        // 无命名参数零扰动
        let plain = "SELECT * FROM read_csv('x.csv')";
        assert_eq!(rewrite_read_csv_args(plain), plain);
        // 非 read_csv 函数不动
        let other = "SELECT count(*) FROM generate_series(5)";
        assert_eq!(rewrite_read_csv_args(other), other);
        // 字符串字面量内的 read_csv 文本不动
        let lit = "SELECT 'call read_csv(x,y) today'";
        assert_eq!(rewrite_read_csv_args(lit), lit);
    }

    // sniff_csv 命名参数编码（normalize_names 语料链）
    #[test]
    fn test_rewrite_sniff_csv_args() {
        let out = rewrite_read_csv_args(
            "select columns from sniff_csv('F:/x.csv',  normalize_names = true)",
        );
        assert!(
            out.contains("sniff_csv('F:/x.csv?normalize_names=true')"),
            "sniff args: {out}"
        );
    }

    // 裸 FROM 查询（DuckDB 方言）：FROM t → SELECT * FROM t
    #[test]
    fn test_rewrite_bare_from() {
        assert_eq!(
            rewrite_bare_from("FROM my_varchars;"),
            "SELECT * FROM my_varchars;"
        );
        assert_eq!(
            rewrite_bare_from("from t limit 2"),
            "SELECT * from t limit 2"
        );
        // FROM-SELECT 顺序形态不处理
        assert_eq!(rewrite_bare_from("FROM t SELECT a"), "FROM t SELECT a");
        // 非语句首 FROM 不动
        assert_eq!(rewrite_bare_from("SELECT * FROM t"), "SELECT * FROM t");
        // 词边界：FROMAGE 不动
        assert_eq!(rewrite_bare_from("FROMAGE"), "FROMAGE");
    }

    #[test]
    fn test_named_option_pair() {
        // k=v / k = v / k v 三形态 + 引号剥离
        assert_eq!(
            named_option_pair("header = 0"),
            Some(("header".into(), "0".into()))
        );
        assert_eq!(
            named_option_pair("delim '|'"),
            Some(("delim".into(), "|".into()))
        );
        assert_eq!(
            named_option_pair("header=true"),
            Some(("header".into(), "true".into()))
        );
        // 值含结构符 → 拒绝编码
        assert_eq!(named_option_pair("columns = {'a':'INT'}"), None);
        // 键非标识符 → 拒绝
        assert_eq!(named_option_pair("'weird key'=1"), None);
        assert_eq!(named_option_pair(""), None);
    }

    // ORDER BY ALL 改写测试（2026-09-13，全库 sweep `No field named all` 185 条）
    #[test]
    fn test_rewrite_order_by_all() {
        // 基本形态：3 列投影 → ORDER BY 1, 2, 3
        let out = rewrite_order_by_all("SELECT a, b, c FROM t ORDER BY ALL");
        assert!(
            out.to_ascii_uppercase().contains("ORDER BY 1, 2, 3"),
            "basic rewrite: {out}"
        );
        // 方向修饰继承：ALL DESC → 每列 DESC
        let out2 = rewrite_order_by_all("SELECT i, j FROM tbl ORDER BY ALL DESC");
        assert!(
            out2.to_ascii_uppercase().contains("ORDER BY 1 DESC, 2 DESC"),
            "desc inherited per column: {out2}"
        );
        // ASC + NULLS 修饰
        let out3 = rewrite_order_by_all(
            "SELECT f FROM floats WHERE f >= 1 ORDER BY ALL ASC NULLS LAST",
        );
        assert!(
            out3.to_ascii_uppercase().contains("1 ASC NULLS LAST"),
            "asc nulls inherited: {out3}"
        );
        // 表达式投影（非裸列）计列数：date_part 两列
        let out4 = rewrite_order_by_all(
            "select extract(year from d), extract(month from d) from dates group by 1, 2 ORDER BY ALL",
        );
        assert!(
            out4.to_ascii_uppercase().contains("ORDER BY 1, 2"),
            "expression projection counts: {out4}"
        );
        // Wildcard 投影列数未知 → 保守不改写（原样返回）
        let out5 = rewrite_order_by_all("SELECT * FROM employee ORDER BY ALL");
        assert_eq!(out5, "SELECT * FROM employee ORDER BY ALL");
        // 不含 ALL 的普通 ORDER BY 零扰动
        let plain = "SELECT a FROM t ORDER BY a DESC";
        assert_eq!(rewrite_order_by_all(plain), plain);
        // 列名恰好叫 all 的引用形态：`ORDER BY all`（无修饰、大小写敏感的
        // keyword 匹配不命中 All 分支）→ AST 是列引用，改写不发生 → 原样
        // 返回（防扰动分支）。DF 按 No field named all 报错（保持原行为）。
        let out7 = rewrite_order_by_all("SELECT all FROM t ORDER BY all");
        assert_eq!(out7, "SELECT all FROM t ORDER BY all");
    }

    // FROM 文件路径字面量改写测试（2026-09-16，test_decimal 语料实锤）
    #[test]
    fn test_rewrite_from_file_literal() {
        // 语句中部 FROM 'csv' → read_csv
        let out = rewrite_from_file_literal(
            "select typeof (col_a) FROM 'F:/data/x/decimal.csv'",
        );
        assert_eq!(
            out,
            "select typeof (col_a) FROM read_csv('F:/data/x/decimal.csv')"
        );
        // 大小写不敏感的 from
        let out2 = rewrite_from_file_literal("SELECT * from 'a/b.PARQUET'");
        assert_eq!(out2, "SELECT * from read_parquet('a/b.PARQUET')");
        // json 后缀
        let out3 = rewrite_from_file_literal("SELECT a FROM 'x/y.json'");
        assert_eq!(out3, "SELECT a FROM read_json('x/y.json')");
        // 非文件后缀不改写（普通字符串字面量不是 FROM 目标形态）
        let keep = "SELECT c FROM t WHERE s = 'x.csv'";
        assert_eq!(rewrite_from_file_literal(keep), keep);
        // 字面量内的 FROM 'path' 不改写
        let quoted = "SELECT * FROM t WHERE note = 'see FROM ''a.csv'' below'";
        assert_eq!(rewrite_from_file_literal(quoted), quoted);
        // 多行/空白容忍
        let out4 = rewrite_from_file_literal("SELECT *\nFROM\n  'd/f.csv'\nWHERE a=1");
        assert_eq!(out4, "SELECT *\nFROM read_csv('d/f.csv')\nWHERE a=1");
    }

    #[test]
    fn test_rewrite_empty_in_list() {
        // WHERE 位空列表 → 0 行子查询（空集 IN 恒 false 语义保留）
        let out = rewrite_empty_in_list("SELECT 1 FROM t1 WHERE 1 IN ()");
        assert_eq!(out, "SELECT 1 FROM t1 WHERE 1 IN (SELECT NULL WHERE 1=0)");
        // NOT IN 空列表：NOT 部分原样保留
        let out2 = rewrite_empty_in_list("SELECT 1 FROM t1 WHERE 1 NOT IN ()");
        assert_eq!(
            out2,
            "SELECT 1 FROM t1 WHERE 1 NOT IN (SELECT NULL WHERE 1=0)"
        );
        // 多余空白形态
        let out3 = rewrite_empty_in_list("select 1 where 1.0 IN  (  )");
        assert_eq!(out3, "select 1 where 1.0 IN (SELECT NULL WHERE 1=0)");
        // 非空列表零扰动
        let keep = "SELECT 1 FROM t1 WHERE 1 IN (2, 3)";
        assert_eq!(rewrite_empty_in_list(keep), keep);
        // 非空子查询列表零扰动
        let keep2 = "SELECT 1 WHERE 1 IN (SELECT * FROM t1)";
        assert_eq!(rewrite_empty_in_list(keep2), keep2);
        // 字符串字面量内的 IN () 不改写
        let quoted = "SELECT 'IN ()' FROM t WHERE s = 'not in ()'";
        assert_eq!(rewrite_empty_in_list(quoted), quoted);
        // 词边界：标识符内 in 不命中（如 Lin、_in）
        let ident = "SELECT lin() FROM t WHERE _in = 1";
        assert_eq!(rewrite_empty_in_list(ident), ident);
        // 函数名 IN 后无 ( 紧跟的列表形态不受影响：IN(非空)
        let nonempty = "SELECT 1 WHERE 1 IN(2)";
        assert_eq!(rewrite_empty_in_list(nonempty), nonempty);
    }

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

    // 表函数列别名转写测试（2026-09-09，topn 82 条连坐根因修复）
    #[test]
    fn test_rewrite_table_function_column_aliases() {
        // 无别名 range() → 插入列别名
        let sql = "SELECT i FROM range(1000)";
        let out = rewrite_table_function_column_aliases(sql);
        assert!(
            out.contains("__pks_tfn(range)"),
            "Expected __pks_tfn alias, got: {}",
            out
        );
        // 有别名 range() → 不转写
        let sql2 = "SELECT i FROM range(1000) AS t";
        let out2 = rewrite_table_function_column_aliases(sql2);
        assert_eq!(sql2, out2, "Should not rewrite when alias exists");
        // 有列别名 range() → 不转写
        let sql3 = "SELECT i FROM range(1000) tbl(i)";
        let out3 = rewrite_table_function_column_aliases(sql3);
        assert_eq!(sql3, out3, "Should not rewrite when column alias exists");
        // generate_series 无别名 → 插入列别名
        let sql4 = "SELECT * FROM generate_series(1, 10)";
        let out4 = rewrite_table_function_column_aliases(sql4);
        assert!(
            out4.contains("__pks_tfn(generate_series)"),
            "Expected __pks_tfn alias for generate_series, got: {}",
            out4
        );
        // 复杂 CTAS 形态
        let sql5 = "CREATE TABLE integers AS SELECT i, i j FROM range(1000) tbl(i) UNION ALL SELECT NULL i, range j FROM range(1000)";
        let out5 = rewrite_table_function_column_aliases(sql5);
        assert!(
            out5.contains("__pks_tfn(range)"),
            "Expected __pks_tfn alias in CTAS, got: {}",
            out5
        );
        // 词边界：`xfrom range` 不转写（from 是列名前缀的一部分）
        let sql6 = "SELECT xfrom FROM t WHERE xfrom > 1 AND other FROM range(5)";
        let out6 = rewrite_table_function_column_aliases(sql6);
        assert!(
            !out6[..out6.find("FROM range").unwrap()].contains("__pks_tfn"),
            "First FROM t should not be rewritten: {}",
            out6
        );
        // 换行分隔的 FROM（快路径曾漏掉的形态）
        let sql7 = "SELECT range\nFROM range(5)";
        let out7 = rewrite_table_function_column_aliases(sql7);
        assert!(
            out7.contains("__pks_tfn(range)"),
            "Newline-separated FROM should be rewritten: {}",
            out7
        );
        // 多参数 range
        let sql8 = "SELECT generate_series FROM generate_series(1, 10, 2)";
        let out8 = rewrite_table_function_column_aliases(sql8);
        assert!(
            out8.contains("__pks_tfn(generate_series)"),
            "Multi-arg generate_series: {}",
            out8
        );
        // JOIN 后的 range(5) 无别名同样转写（2026-09-13 扩展：与 FROM 同形）
        let sql9 = "SELECT * FROM t1 JOIN range(5) ON true";
        let out9 = rewrite_table_function_column_aliases(sql9);
        assert!(
            out9.contains("__pks_tfn(range)"),
            "JOIN-range no-alias should now be rewritten: {}",
            out9
        );
        // WHERE/UNION/LIMIT 等子句关键字跟随 = 无别名（原误判为别名漏转写）
        let sql11 = "SELECT range FROM range(1000) WHERE range > 5";
        let out11 = rewrite_table_function_column_aliases(sql11);
        assert!(
            out11.contains("__pks_tfn(range)"),
            "WHERE-following no-alias should be rewritten: {}",
            out11
        );
        let sql12 = "SELECT i FROM range(1000) UNION ALL SELECT NULL FROM range(3)";
        let out12 = rewrite_table_function_column_aliases(sql12);
        assert_eq!(
            out12.matches("__pks_tfn(range)").count(),
            2,
            "UNION-following both arms rewritten: {}",
            out12
        );
        let sql13 = "SELECT i FROM range(1000) LIMIT 5";
        let out13 = rewrite_table_function_column_aliases(sql13);
        assert!(
            out13.contains("__pks_tfn(range)"),
            "LIMIT-following no-alias should be rewritten: {}",
            out13
        );
        // 字符串字面量内的 FROM range 不转写（in_quote 跳过括号配对，
        // 但字面量里的 FROM 关键字本身……本实现会匹配——记录当前行为边界）
        let sql10 = "SELECT 'literal with FROM range(5)' AS s FROM t";
        let out10 = rewrite_table_function_column_aliases(sql10);
        // 字面量里的 range( 在快路径 has_range 命中，但主循环只转写 FROM 后的
        // 表函数——字面量内 FROM 前是 'with '，后面跟的是 range(5)' 不是 FROM 后
        // 直接跟 range(——不会转写。验证输出不变。
        assert_eq!(out10, sql10, "Literal FROM range(5) stays untouched");
    }
}


#[cfg(test)]
mod mysql_dialect_rewrite_tests {
    use super::rewrite_mysql_dialect_expressions as rw;

    #[test]
    fn double_quoted_datetime_literal_becomes_single() {
        // MySQL 双引号字符串（含空格/冒号）→ 单引号（BATCH-13 第四批）
        assert_eq!(
            rw("select timediff(\"1997-01-01 23:59:59\",\"1995-12-31 23:59:59\")"),
            "select timediff('1997-01-01 23:59:59','1995-12-31 23:59:59')"
        );
        assert_eq!(
            rw("select addtime(\"-01:01:01.01\",\"1 1:1:1\")"),
            "select addtime('-01:01:01.01','1 1:1:1')"
        );
    }

    #[test]
    fn double_quoted_date_only_literal_becomes_single() {
        // 纯日期体（无空格无冒号，YYYY- 前缀）也转
        assert_eq!(
            rw("select datediff(\"1997-12-31\",\"1997-12-30\")"),
            "select datediff('1997-12-31','1997-12-30')"
        );
    }

    #[test]
    fn double_quoted_identifier_untouched() {
        // 标准标识符（无空格无冒号）不动
        assert_eq!(rw("select \"col_a\" from t"), "select \"col_a\" from t");
        assert_eq!(rw("select \"col-a\" from t"), "select \"col-a\" from t");
    }

    #[test]
    fn double_quoted_comparison_context_becomes_single() {
        // BATCH-17：比较上下文单词体——`="Colombo"` / `LIKE "%cultivation"`
        // 双引号必是字符串（标准标识符不出现在比较运算符右侧）
        assert_eq!(
            rw("select fld3 from t2 where fld3=\"Colombo\""),
            "select fld3 from t2 where fld3='Colombo'"
        );
        assert_eq!(
            rw("select fld3 from t2 where fld3 like \"%cultivation\""),
            "select fld3 from t2 where fld3 like '%cultivation'"
        );
        // IN 列表内、<> / != 形态
        assert_eq!(
            rw("select a from t where a in(\"x\",\"y\")"),
            "select a from t where a in('x','y')"
        );
        assert_eq!(
            rw("select a from t where a != \"zz\""),
            "select a from t where a != 'zz'"
        );
    }

    #[test]
    fn double_quoted_select_position_untouched() {
        // SELECT 投影位/表名位仍是标识符语义，不误转（BATCH-17 回归保护）
        assert_eq!(
            rw("select \"col_a\" from t where b=1"),
            "select \"col_a\" from t where b=1"
        );
    }

    #[test]
    fn double_quoted_single_quote_escaped_by_doubling() {
        // 体内单引号翻倍转义（SQL 标准）
        assert_eq!(
            rw("select \"it's a test string\""),
            "select 'it''s a test string'"
        );
    }

    #[test]
    fn bit_literal_becomes_string() {
        // BIT→Bytes 语义下：b'xxx' 改写为字符串形态（与 BIT 字节存储对齐）
        assert_eq!(rw("insert into t1 values (b'1')"), "insert into t1 values ('1')");
        assert_eq!(rw("WHERE a = B'101'"), "WHERE a = '101'");
        // 含其他字符 → 保留字符串形态
        assert_eq!(rw("select b'x1'"), "select 'x1'");
        assert_eq!(rw("select b''"), "select ''");
    }

    #[test]
    fn bit_literal_inside_string_not_touched() {
        // 字符串内部的 b'1' 不改写
        assert_eq!(rw("select 'xb''1'''"), "select 'xb''1'''");
        assert_eq!(rw("select 'b'1''"), "select 'b'1''");
    }

    #[test]
    fn explain_format_stripped() {
        assert_eq!(
            rw("EXPLAIN FORMAT=TREE select 1"),
            "EXPLAIN select 1"
        );
        assert_eq!(
            rw("explain format=json select * from t"),
            "explain select * from t"
        );
        assert_eq!(
            rw("EXPLAIN ANALYZE FORMAT=TREE select 1"),
            "EXPLAIN ANALYZE select 1"
        );
        // 无 FORMAT 的 EXPLAIN 不动
        assert_eq!(rw("EXPLAIN select 1"), "EXPLAIN select 1");
    }

    #[test]
    fn cast_as_datetime_becomes_timestamp() {
        assert_eq!(
            rw("CAST('2009-04-03' AS DATETIME)"),
            "CAST('2009-04-03' AS TIMESTAMP)"
        );
        // 关键字统一大写输出（SQL 大小写不敏感）
        assert_eq!(rw("cast(a as datetime)"), "cast(a AS TIMESTAMP)");
        // 非 CAST 上下文的 DATETIME（列名）不动——AS 后必须紧跟 DATETIME
        assert_eq!(rw("select datetime from t"), "select datetime from t");
    }

    #[test]
    fn ucase_lcase_become_upper_lower() {
        assert_eq!(rw("UCASE('ab')"), "UPPER('ab')");
        assert_eq!(rw("lcase(x)"), "LOWER(x)");
        assert_eq!(rw("select myucase(x)"), "select myucase(x)", "词边界保护");
    }

    #[test]
    fn fast_path_noop() {
        assert_eq!(rw("select 1"), "select 1");
        assert_eq!(rw("select a from t where b = 2"), "select a from t where b = 2");
    }

    #[test]
    fn time_literal_read_path_uses_microsecond_arrow_cast() {
        // BATCH-28：DF sqltorel 把 TIME'..' 硬编码 Time64(ns)，PKS 列侧 µs
        // ——读路径改写 arrow_cast 显式 µs 对齐（range_types.slt 11 条）
        let out = rw("SELECT COUNT(*) FROM t1 WHERE pk > TIME'02:00:00'");
        assert!(
            out.contains("arrow_cast('02:00:00', 'Time64(Microsecond)')"),
            "实际: {out}"
        );
        // 写路径不改写（DSQP TypedString 按列 FieldType 转换已对齐）
        let ins = rw("INSERT INTO t1 VALUES (TIME'01:00:00')");
        assert!(!ins.contains("arrow_cast"), "写路径不应改写，实际: {ins}");
        // 字符串体内 TIME' 字样不误伤
        let lit = rw("SELECT 'it is TIME''12'");
        assert!(!lit.contains("arrow_cast"), "字符串体内不应改写，实际: {lit}");
    }

    #[test]
    fn match_against_rewrite_covers_corpus_forms() {
        use super::rewrite_match_against as ma;
        // 自然语言模式（WHERE 面补 > 0——DF 拒绝非布尔 filter 谓词）
        assert_eq!(
            ma("SELECT a FROM t1 WHERE MATCH (message) AGAINST ('steve')"),
            "SELECT a FROM t1 WHERE match_against(message, 'steve', false) > 0"
        );
        // 布尔模式 + 紧凑形态
        assert_eq!(
            ma("SELECT a FROM t1 WHERE MATCH(message) AGAINST('+abc' IN BOOLEAN MODE)"),
            "SELECT a FROM t1 WHERE match_against(message, '+abc', true) > 0"
        );
        // 多列 + ORDER BY 位置（分数表达式，不补 > 0）
        assert_eq!(
            ma("SELECT a FROM t1 ORDER BY MATCH(t1.name, t2.name) AGAINST ('string' IN BOOLEAN MODE) DESC"),
            "SELECT a FROM t1 ORDER BY match_against(t1.name, t2.name, 'string', true) DESC"
        );
        // 投影位置（分数表达式）
        assert_eq!(
            ma("SELECT a, MATCH (message) AGAINST ('steve') FROM t1"),
            "SELECT a, match_against(message, 'steve', false) FROM t1"
        );
        // AND/OR 谓词上下文同样补 > 0
        assert_eq!(
            ma("SELECT a FROM t1 WHERE a in (2,7) and MATCH (message) AGAINST ('steve')"),
            "SELECT a FROM t1 WHERE a in (2,7) and match_against(message, 'steve', false) > 0"
        );
        // 字符串体内的 MATCH 字样不改写
        assert_eq!(
            ma("SELECT 'MATCH (x) AGAINST (y)'"),
            "SELECT 'MATCH (x) AGAINST (y)'"
        );
        // 缺 AGAINST 的裸 MATCH 原样返回
        assert_eq!(ma("SELECT MATCH(a) FROM t"), "SELECT MATCH(a) FROM t");
    }
}

#[cfg(test)]
mod partition_violation_tests {
    use super::{mysql_partition_violation, parse_sql};

    #[test]
    fn forbidden_partition_key_types_rejected() {
        // MySQL pinned：RANGE/LIST COLUMNS 键为禁型 → 建表失败（语料 9 例）
        for ty in ["FLOAT", "DOUBLE", "DECIMAL", "TEXT", "BLOB", "BIT(1)", "ENUM('a','b')", "SET('a')", "TIME"] {
            let sql = format!("CREATE TABLE t1 (a {ty}) PARTITION BY RANGE COLUMNS (a) (PARTITION p0 VALUES LESS THAN (1))");
            let v = mysql_partition_violation(&sql);
            assert!(v.is_some(), "{ty} 应判违规, got None");
            assert!(v.unwrap().contains("not allowed as partition field"));
        }
    }

    #[test]
    fn duplicate_partition_key_rejected() {
        // COLUMNS(a,a) → 重复键（语料 4 例）
        let sql = "CREATE TABLE t1 (a int, b int) PARTITION BY LIST COLUMNS(a,a) (PARTITION p VALUES IN ((1,1)))";
        let v = mysql_partition_violation(sql);
        assert!(v.is_some());
        assert!(v.unwrap().contains("duplicate partition key"));
    }

    #[test]
    fn maxvalue_non_last_position_rejected() {
        // VALUES LESS THAN (maxvalue, 10) → MAXVALUE 非末位（语料 8 例）
        let sql = "CREATE TABLE t1 (a int, b int) PARTITION BY RANGE COLUMNS (a,b) (PARTITION p0 VALUES LESS THAN (maxvalue, 10), PARTITION p1 VALUES LESS THAN (maxvalue, maxvalue))";
        let v = mysql_partition_violation(sql);
        assert!(v.is_some());
        assert!(v.unwrap().contains("MAXVALUE must be the last"));
    }

    #[test]
    fn maxvalue_last_position_allowed() {
        // MAXVALUE 末位 = 合法（不能误伤）
        let sql = "CREATE TABLE t1 (a int, b int) PARTITION BY RANGE COLUMNS (a,b) (PARTITION p0 VALUES LESS THAN (maxvalue, maxvalue))";
        assert!(mysql_partition_violation(sql).is_none());
    }

    #[test]
    fn legal_partition_ddl_untouched() {
        // 合法分区 DDL 零误伤。注意：TIMESTAMP/DATETIME 作 RANGE/LIST COLUMNS
        // 键在 MySQL 5.x（语料 pinned）是禁的——合法案例只取语料实证形态
        // （int/varchar/date/char 键；DATETIME 键改用 DATE 验证合法面）。
        for sql in [
            "CREATE TABLE t1 (a int, b varchar(10), primary key(a)) partition by range (a) partitions 2 (partition x1 values less than (25))",
            "CREATE TABLE t1 (a varchar(5)) partition by range columns (a) (partition p0 values less than (0x0041))",
            "CREATE TABLE t1 (a int, b date) partition by range columns (a,b) (partition p0 values less than (1,'2020-01-01'))",
            "CREATE TABLE t1 (a int, b int) partition by range columns (a,b) (partition p0 values less than (maxvalue, maxvalue))",
            "CREATE TABLE t1 (a int, b int) partition by list columns (a,b) (partition p0 values in ((1,2)))",
            "CREATE TABLE t1 (a int) partition by key (a)",
            "CREATE TABLE t1 (a int)",
        ] {
            assert!(
                mysql_partition_violation(sql).is_none(),
                "合法 DDL 误判: {sql}"
            );
        }
    }

    #[test]
    fn parse_sql_rejects_forbidden_partition_create() {
        // 分层契约（BATCH-20 修正）：parse_sql 层**放行**（分区子句剥掉后是合法
        // DDL），违规判定由建表执行点（router CreateTable 分支）调用
        // mysql_partition_violation 完成——parse_sql 层拒绝会落 DF 兜底照样
        // 建表（首轮实证 ok -7 假阴性）。
        let sql = "CREATE TABLE t1 (a FLOAT) PARTITION BY RANGE COLUMNS (a) (PARTITION p0 VALUES LESS THAN (0.0))";
        assert!(parse_sql(sql).is_ok(), "parse_sql 应放行（剥分区子句）");
        let v = mysql_partition_violation(sql);
        assert!(v.is_some(), "建表点校验必须判违规");
        assert!(v.unwrap().contains("not allowed as partition field"));
    }

    #[test]
    fn parse_sql_accepts_legal_partition_create() {
        // 合法分区 CREATE 仍可解析（Generic 降级单表）
        let sql = "CREATE TABLE t1 (a int, b int) partition by range (a) partitions 2 (partition x1 values less than (25))";
        assert!(parse_sql(sql).is_ok());
    }
}

#[cfg(test)]
mod partition_violation_extended_tests {
    use super::mysql_partition_violation;

    #[test]
    fn timestamp_datetime_keys_allowed() {
        // BATCH-20 修正：TIMESTAMP/DATETIME/DATE 全部合法（MySQL 8.0 允许
        // 日期时间族作 COLUMNS 键；partition_pruning.slt:2356 DATETIME 键
        // ok 块实证）。首版曾禁 TIMESTAMP/DATETIME（5.x pinned 行为），
        // 误伤合法面已撤。
        for ty in ["TIMESTAMP", "DATETIME", "DATE"] {
            let sql = format!(
                "CREATE TABLE t1 (d {ty}) PARTITION BY RANGE COLUMNS(d) (PARTITION p0 VALUES LESS THAN ('2000-01-01'))"
            );
            assert!(
                mysql_partition_violation(&sql).is_none(),
                "{ty} 键不应判违规"
            );
        }
    }

    #[test]
    fn null_value_in_partition_def_rejected() {
        // VALUES LESS THAN 含 NULL → 禁（语料 175 行 error 块）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by range columns (a,b) (partition p0 values less than (NULL, maxvalue))"
        )
        .is_some());
        // VALUES IN 含 NULL → **合法**（MySQL LIST 语义；语料 217/238/313 行
        // ok 块实证——BATCH-20 首版误拒导致 3 文件级联，纪律锚定）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int signed) partition by list columns(a) ( partition p0 values in (1, 3, 5, 7, 9, NULL), partition p1 values in (0, 2, 4, 6, 8))"
        )
        .is_none());
    }

    #[test]
    fn maxvalue_in_values_in_rejected() {
        // MAXVALUE 不得出现在 VALUES IN（语料 442/445 行）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by list columns(a,b) (partition p0 values in ((maxvalue,maxvalue)))"
        )
        .is_some());
    }

    #[test]
    fn value_count_mismatch_rejected() {
        // LESS THAN 元组值数与键数不一致（语料 484 `(10)` vs 2 键）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by range columns(a,b) (partition p0 values less than (10))"
        )
        .is_some());
        // 多键 VALUES IN 元素非元组（语料 280 `values in (2, 1)` vs 键 (a) 单键合法、
        // 但 310 的 `values in ((4),(NULL),(3))` 元素是括号但值数 1≠1? 键 (a) 单键合法——
        // 此处验多键形态）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by list columns(a,b) (partition p0 values in (1, 2))"
        )
        .is_some(), "多键 VALUES IN 裸标量应拒");
    }

    #[test]
    fn empty_partition_by_rejected() {
        // 空 PARTITION BY（语料 190 行）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by;"
        )
        .is_some());
    }

    #[test]
    fn legal_values_in_forms_untouched() {
        // 合法 VALUES IN 不误伤：单键多标量 / 多键元组
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int) partition by list columns(a) (partition p0 values in (2, 1))"
        )
        .is_none());
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by list columns(a,b) (partition p0 values in ((1,2),(3,4)))"
        )
        .is_none());
    }
}

#[cfg(test)]
mod b49r_xor_tests {
    use super::rewrite_boolean_xor;

    /// BATCH-49R：布尔 XOR 恒等式改写（parser_precedence 39 条实锤的
    /// DF BitXor 不认布尔操作数面）。
    #[test]
    fn xor_simple_operands() {
        assert_eq!(
            rewrite_boolean_xor("A XOR B"),
            "((A) AND (NOT (B))) OR ((NOT (A)) AND (B))"
        );
    }

    #[test]
    fn xor_parenthesized_operands() {
        // 括号配对单元整体作操作数
        assert_eq!(
            rewrite_boolean_xor("(A OR B) XOR C"),
            "(((A OR B)) AND (NOT (C))) OR ((NOT ((A OR B))) AND (C))"
        );
        // 嵌套：内层先消（实现按操作数原文包裹，左操作数整段括号再包一层）
        assert_eq!(
            rewrite_boolean_xor("(A XOR B) XOR C"),
            "(((((A) AND (NOT (B))) OR ((NOT (A)) AND (B)))) AND (NOT (C))) OR ((NOT ((((A) AND (NOT (B))) OR ((NOT (A)) AND (B))))) AND (C))"
        );
    }

    #[test]
    fn xor_chain_and_boundaries() {
        // 链式（左结合逐个消解，结果递归收敛）
        let out = rewrite_boolean_xor("A XOR B XOR C");
        assert!(!out.contains(" XOR "), "链式必须全消: {out}");
        // 词边界：XORS 列名不误伤
        assert_eq!(rewrite_boolean_xor("select XORS from t"), "select XORS from t");
        // 无 XOR 零动作
        assert_eq!(
            rewrite_boolean_xor("select a + b from t"),
            "select a + b from t"
        );
    }

    /// 三值逻辑等价抽查：NULL 传播与 XOR 一致（TRUE XOR NULL = NULL——
    /// 改写后 (T AND NOT NULL) OR (NOT T AND NULL) = NULL OR NULL = NULL）。
    #[test]
    fn xor_null_semantics_reasoning() {
        // 结构断言（值语义由语料对拍覆盖）：恒等式骨架正确
        let out = rewrite_boolean_xor("A XOR B");
        assert!(out.contains("AND (NOT (B))") && out.contains("AND (B))"), "{out}");
    }
}
