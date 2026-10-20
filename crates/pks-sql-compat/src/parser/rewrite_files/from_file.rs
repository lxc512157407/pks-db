//! FROM 文件面改写（自 rewrite_files.rs 1:1 下沉）：bare_delete/empty_in/bare_from/from_file_literal + 选项辅助。

//! 文件读取与 FROM 改写组（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::super::rewrite_partition::{matching_paren, split_top_level_commas};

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
pub(crate) fn object_option_pair(arg: &str) -> Option<(String, String)> {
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
pub(crate) fn percent_encode(s: &str) -> String {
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
pub(crate) fn named_option_pair(arg: &str) -> Option<(String, String)> {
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
pub(crate) fn split_top_level_args(s: &str) -> Vec<String> {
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

pub(crate) fn binary_op_chain_len(sql: &str) -> Option<usize> {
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

/// 顶层 `TABLE name [ORDER BY ...]` → `SELECT * FROM name [ORDER BY ...]`
/// （BATCH-103）。
///
/// PG 的 `TABLE t` 是 `SELECT * FROM t` 的简写；sqlparser 0.62 只在**查询体**
/// 内支持 `SetExpr::Table`（`INSERT ... TABLE x` 等），顶层 `TABLE t;` 语句
/// 不认 → parse 失败 → DF 同样拒（`Expected: an SQL statement, found: TABLE`，
/// bit/identity/generated 等 29 站点实锚）。文本改写保守窄化：
/// - 只认语句**首个词** TABLE（前导空白后，词边界）；
/// - 排除 `TABLE` 后紧跟 `(`（`TABLE(...)` 函数形态不存在，防御）；
/// - 尾部（ORDER BY/LIMIT 等）原样保留——SELECT 语义完全等价。
pub fn rewrite_bare_table(sql: &str) -> String {
    let head = sql.trim_start();
    let up = head.to_ascii_uppercase();
    if !up.starts_with("TABLE") {
        return sql.to_string();
    }
    // 词边界：TABLE 后必须空白（排除 TABLESAMPLE 之类标识符片段）
    let rest = &head[5..];
    if !rest.starts_with(|c: char| c.is_whitespace()) {
        return sql.to_string();
    }
    format!("SELECT * FROM {}", rest.trim_start())
}

#[cfg(test)]
mod bare_table_tests {
    use super::rewrite_bare_table;

    #[test]
    fn rewrites_plain_table() {
        assert_eq!(rewrite_bare_table("TABLE bit_defaults;"), "SELECT * FROM bit_defaults;");
    }

    #[test]
    fn rewrites_table_with_order_by() {
        assert_eq!(
            rewrite_bare_table("TABLE information_schema.enabled_roles ORDER BY role_name COLLATE \"C\";"),
            "SELECT * FROM information_schema.enabled_roles ORDER BY role_name COLLATE \"C\";"
        );
    }

    #[test]
    fn leaves_other_statements_untouched() {
        for sql in [
            "SELECT * FROM t",
            "TABLESAMPLE (10)",
            "CREATE TABLE t (a int)",
        ] {
            assert_eq!(rewrite_bare_table(sql), sql, "sql: {sql}");
        }
    }
}
