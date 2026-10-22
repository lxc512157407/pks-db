//! PG 全文检索 SQL 表面 → BM25 内核兼容层（批次 B，2026-10-21）。
//!
//! 复用 `rewrite_match_against` 已接线的 `match_against(cols, query, boolean)`
//! UDF（crates/pks-sql-compat/src/math_functions/match_against.rs，对接 BM25
//! 倒排内核）。PKS 已有 BM25 内核（`storage::bm25::TextPostingIndex` 接生产写
//! 路径）+ RRF 混合检索（`text_hybrid_ops.rs`），缺的只是 PG 用户熟悉的 SQL
//! 表面。本改写把 PG 全文检索语法子集翻译到 `match_against`，零新内核代码。
//!
//! 翻译规则：
//!   to_tsvector(<e>)                   → <e>
//!       （文本列在插入时已进 BM25 倒排；tsvector=tokenized 形态，PKS 内部已算）
//!   to_tsquery(<q>) / plainto_tsquery(<q>) / phraseto_tsquery(<q>) → <q>
//!       （tsquery 在 PKS 侧=查询字符串）
//!   <a> @@ <b>                         → match_against(<a>, <b>, false) > 0
//!   ts_rank(<a>,<b>) / ts_rank_cd(...)  → match_against(<a>, <b>, false)
//!
//! 引号/注释感知，未命中零扰动（同 rewrite_match_against 风格，纯文本手术）。

use super::rewrite_partition::{matching_paren, split_top_level_commas};

/// PG 全文检索包裹函数（剥离后取内部表达式/字面量）。
const TS_WRAPPERS: &[&str] = &[
    "to_tsvector",
    "to_tsquery",
    "plainto_tsquery",
    "phraseto_tsquery",
];

/// 文本层全文检索改写入口。
pub fn rewrite_pg_fulltext(sql: &str) -> String {
    // 快路径：不含任何 PG 全文检索关键字则零开销返回。
    let u = sql.to_ascii_uppercase();
    if !u.contains("@@")
        && !u.contains("TO_TSVECTOR")
        && !u.contains("TO_TSQUERY")
        && !u.contains("PLAINTO_TSQUERY")
        && !u.contains("PHRASETO_TSQUERY")
        && !u.contains("TS_RANK")
    {
        return sql.to_string();
    }
    // ① 先剥 to_tsvector/to_tsquery/... 包裹（允许嵌套，循环至稳定）。
    let mut s = strip_ts_wrappers(sql);
    // ② @@ 操作符 → match_against(left, right, false) > 0（可多次，链式/并列）。
    s = rewrite_ts_match(&s);
    // ③ ts_rank / ts_rank_cd → match_against(left, right, false)。
    s = rewrite_ts_rank(&s);
    s
}

/// 剥除 TS_WRAPPERS 中的包裹函数调用，取内部表达式。允许嵌套（最多 4 层）。
fn strip_ts_wrappers(sql: &str) -> String {
    let mut out = sql.to_string();
    for _ in 0..4 {
        let stripped = strip_ts_wrappers_one_pass(&out);
        if stripped == out {
            break;
        }
        out = stripped;
    }
    out
}

fn strip_ts_wrappers_one_pass(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    // 字面量/注释状态机，避免剥除字符串体内的函数名。
    let mut in_squote = false;
    let mut in_dquote = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    while i < n {
        let ch = b[i];
        // 注释/引号处理（与 rewrite_table_function_column_aliases 同款感知）。
        if !in_block_comment && !in_dquote && !in_squote {
            if !in_line_comment && ch == b'-' && i + 1 < n && b[i + 1] == b'-' {
                in_line_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
            if !in_line_comment && ch == b'/' && i + 1 < n && b[i + 1] == b'*' {
                in_block_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
        }
        if in_line_comment {
            out.push(ch as char);
            if ch == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            out.push(ch as char);
            if ch == b'*' && i + 1 < n && b[i + 1] == b'/' {
                in_block_comment = false;
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if !in_dquote && ch == b'\'' {
            in_squote = !in_squote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' {
            in_dquote = !in_dquote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            let c = sql[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // 在词边界探测 TS 包裹函数名。
        let word_boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if word_boundary {
            let mut matched: Option<&str> = None;
            for name in TS_WRAPPERS {
                let len = name.len();
                if i + len <= n
                    && b[i..i + len].eq_ignore_ascii_case(name.as_bytes())
                    && b[i + len] == b'('
                {
                    matched = Some(name);
                    break;
                }
            }
            if let Some(name) = matched {
                let open = i + name.len();
                if let Some(close) = matching_paren(sql, open) {
                    // 剥掉 name(...) → 内部表达式（递归由外层循环处理嵌套）。
                    out.push_str(&sql[open + 1..close]);
                    i = close + 1;
                    continue;
                }
            }
        }
        let c = sql[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// @@ 文本搜索匹配操作符 → match_against(left, right, false) > 0。
/// 引号/注释感知：跳过字面量与注释体内的 @@（如 'a @@ b' 不改写）。
fn rewrite_ts_match(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    let mut in_squote = false;
    let mut in_dquote = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    while i < n {
        let ch = b[i];
        if !in_block_comment && !in_dquote && !in_squote {
            if !in_line_comment && ch == b'-' && i + 1 < n && b[i + 1] == b'-' {
                in_line_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
            if !in_line_comment && ch == b'/' && i + 1 < n && b[i + 1] == b'*' {
                in_block_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
        }
        if in_line_comment {
            out.push(ch as char);
            if ch == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            out.push(ch as char);
            if ch == b'*' && i + 1 < n && b[i + 1] == b'/' {
                in_block_comment = false;
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if !in_dquote && ch == b'\'' {
            in_squote = !in_squote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' {
            in_dquote = !in_dquote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            let c = sql[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // 命中 @@ 操作符（引号/注释外）。
        if ch == b'@' && i + 1 < n && b[i + 1] == b'@' {
            // plan65 S17（2026-10-22）：`@@` 在 PG 里有**两种**语义——全文
            // 检索（`tsvector @@ tsquery`）与 SQL/JSON 的 jsonpath 谓词
            // 匹配（`jsonb @@ jsonpath`）。本层无条件吃 `@@` 会把 jsonpath
            // 形态改成 match_against(...)，df_jsonop 永远拿不到 AtAt 节点：
            // jsonb.slt 40 条 `j @@ '$.wait == null'` 全落
            // "Binary operator 'AtAt' is not supported"，且 df_jsonop 自带
            // `at_question_at_at_rewritten` 单测因此长期红（2026-10-22 实测）。
            // 判据：右操作数是**以 `$` 开头的字符串字面量**即 jsonpath
            // （tsquery 语法不以 `$` 起始），本层原样放过，交给 df_jsonop
            // 改写为 jsonpath_op_match。
            let after = sql[i + 2..].trim_start();
            if after
                .strip_prefix('\'')
                .and_then(|s| s.find('\'').map(|e| &s[..e]))
                .map(is_jsonpath_expr)
                .unwrap_or(false)
            {
                out.push('@');
                i += 1;
                continue;
            }
            // 提取左/右操作数（引号/括号/关键字边界感知）。
            let left_end = i; // 指向第一个 @
            let (left, left_start) = extract_left_operand(sql, left_end);
            let right_start = i + 2; // 跳过 @@
            let right = extract_right_operand(sql, right_start);
            // 左操作数文本已逐字符拷贝进 out 尾部（可能已有前次 @@ 的插入文本，
            // 故 out 与 sql 字节位置不再对齐）。从 out 尾部按左操作数跨度长度回退，
            // 避免残留 "body match_against(...)" 这类重复前缀（多次 @@ 也安全）。
            let drop = i - left_start;
            let new_len = out.len().saturating_sub(drop);
            out.truncate(new_len);
            out.push_str(&format!(
                "match_against({}, {}, false) > 0",
                left.trim(),
                right.trim()
            ));
            i = right_start + right.len();
            continue;
        }
        let c = sql[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// `@@` 右操作数是否为 **jsonpath** 表达式（plan65 S17）。
///
/// jsonpath 字面量不止 `$.a` 一种起手式——语料实锚还有 `'exists($.x)'`、
/// `'exists($ ? (@.a == null))'`、`'strict $.x'`。tsquery 语法（词 +
/// `& | ! <->` + 括号）不含 `$`，故"含 `$` 且以 jsonpath 起手式开头"是
/// 安全判据（双向都不误伤：`'cat'` 无 `$` → 全文；`'$.a'` → jsonpath）。
fn is_jsonpath_expr(lit: &str) -> bool {
    let t = lit.trim();
    // 起手式不止 `$.a`：字面量可前置（`'\"CC\" == $.wait'`）、可包
    // `exists(…)`、可带 `strict`/`lax` 模式前缀——故除起手式外再认体内
    // 的 `$.` / `$[` / `$ ?` 路径片段（tsquery 语法无 `$`，双向不误伤）。
    t.contains('$')
        && (t.starts_with('$')
            || t.starts_with("exists(")
            || t.starts_with("strict ")
            || t.starts_with("lax ")
            || t.contains("$.")
            || t.contains("$[")
            || t.contains("$ ?"))
}

/// 从 `at`（@@ 左 `@` 的位置）向左提取左操作数（文档/tsvector 侧）。
///
/// 边界判定（向后扫描）：
/// - 以 `)` 结尾 → 平衡括号取整个子表达式（如 `(a.b)`）；
/// - 遇结构停符 `,` `(` `;` → 停止（操作数在其后）；
/// - 遇空白 → 看前一个词：连接词（and/or）→ 停在其前；子句引入词
///   （where/from/select/...）→ 操作数紧接其后开始；非关键字（操作数自身或其
///   前一列名）→ 越过该词继续向左找真正的子句边界。
fn extract_left_operand(sql: &str, at: usize) -> (String, usize) {
    let b = sql.as_bytes();
    let mut i = at;
    // 跳过 @@ 左侧紧邻的空白。
    while i > 0 && is_ws(b[i - 1]) {
        i -= 1;
    }
    if i == 0 {
        return (sql[..at].to_string(), 0);
    }
    // 以 ) 结尾 → 平衡括号取整个子表达式。
    if b[i - 1] == b')' {
        if let Some(open) = matching_paren_backward(sql, i - 1) {
            return (sql[open..at].to_string(), open);
        }
    }
    // 向左扫描到操作数边界。
    let mut j = i;
    while j > 0 {
        let c = b[j - 1];
        if c == b',' || c == b'(' || c == b';' {
            break;
        }
        if is_ws(c) {
            let (word, word_start, word_end) = prev_word(sql, j - 1);
            if word.is_empty() {
                break;
            }
            if is_left_connective(&word) {
                // 连接词（and/or）位于前一表达式与当前左操作数之间：
                // 操作数在连接词之后（不含连接词），保留连接词不被截断
                // （如 `a @@ x OR b @@ y` 的 OR 须保留在输出中）。
                j = skip_ws(sql, word_end);
                break;
            }
            if is_clause_introducer(&word) {
                // 子句引入词：操作数紧接其后开始。
                j = skip_ws(sql, word_end);
                break;
            }
            // 非关键字（操作数自身或前一列名）→ 越过该词继续向左找边界。
            j = word_start;
            continue;
        }
        j -= 1;
    }
    (sql[j..at].to_string(), j)
}

/// 左操作数连接词（分隔兄弟表达式，边界停在此词之前）。
fn is_left_connective(w: &str) -> bool {
    matches!(w, "and" | "or")
}

/// 左操作数子句引入词（where/from/select/...，操作数在其后开始）。
fn is_clause_introducer(w: &str) -> bool {
    matches!(
        w,
        "where"
            | "from"
            | "select"
            | "set"
            | "by"
            | "having"
            | "group"
            | "order"
            | "limit"
            | "offset"
            | "join"
            | "on"
            | "union"
            | "intersect"
            | "except"
            | "returning"
            | "as"
            | "not"
            | "is"
            | "fetch"
            | "window"
            | "natural"
            | "inner"
            | "left"
            | "right"
            | "outer"
            | "cross"
            | "full"
            | "asc"
            | "desc"
            | "nulls"
    )
}

/// 从 `at`（@@ 之后首个字符）向右提取右操作数（查询/tsquery 侧）。
fn extract_right_operand(sql: &str, at: usize) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut i = at;
    while i < n && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r') {
        i += 1;
    }
    if i >= n {
        return sql[at..].to_string();
    }
    // 以 ( 开头 → 平衡括号取整个子表达式。
    if b[i] == b'(' {
        if let Some(close) = matching_paren(sql, i) {
            return sql[at..close + 1].to_string();
        }
    }
    // 引号/括号感知扫描：停在最外层结构停符或关键字边界。
    // 单引号体内的 , ) ; 与函数调用的嵌套括号均不截断操作数。
    let mut in_squote = false;
    let mut depth = 0i32;
    let mut j = i;
    while j < n {
        let c = b[j];
        if in_squote {
            if c == b'\'' {
                in_squote = false;
            }
            j += 1;
            continue;
        }
        match c {
            b'\'' => {
                in_squote = true;
                j += 1;
            }
            b'(' => {
                depth += 1;
                j += 1;
            }
            b')' => {
                if depth > 0 {
                    depth -= 1;
                    j += 1;
                } else {
                    break;
                }
            }
            b',' | b';' => break,
            b' ' | b'\t' | b'\n' | b'\r' => {
                let (word, _start, word_end) = next_word(sql, j + 1);
                if is_ts_stopword(&word) {
                    break;
                }
                j = word_end.max(j + 1);
            }
            _ => {
                j += 1;
            }
        }
    }
    sql[at..j].to_string()
}

/// 向后匹配与 `close` 配对的开括号位置。
fn matching_paren_backward(sql: &str, close: usize) -> Option<usize> {
    let b = sql.as_bytes();
    let mut depth = 0i32;
    let mut i = close;
    while i > 0 {
        i -= 1;
        match b[i] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// 取 `pos` 之前（pos 指向空白或起始）的紧邻词、起始与结束位置。
fn prev_word(sql: &str, pos: usize) -> (String, usize, usize) {
    let b = sql.as_bytes();
    let mut end = pos;
    while end > 0 && is_ws(b[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_') {
        start -= 1;
    }
    (sql[start..end].to_ascii_lowercase(), start, end)
}

/// 跳过 `pos` 起的前导空白，返回首个非空白位置。
fn skip_ws(sql: &str, pos: usize) -> usize {
    let b = sql.as_bytes();
    let n = b.len();
    let mut i = pos;
    while i < n && is_ws(b[i]) {
        i += 1;
    }
    i
}

/// 空白判定。
fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\n' || c == b'\r'
}

/// 取 `pos` 之后（pos 指向空白/起始）的紧邻词、起始与结束位置。
fn next_word(sql: &str, pos: usize) -> (String, usize, usize) {
    let b = sql.as_bytes();
    let n = b.len();
    let mut start = pos;
    while start < n && (b[start] == b' ' || b[start] == b'\t' || b[start] == b'\n' || b[start] == b'\r') {
        start += 1;
    }
    let mut end = start;
    while end < n && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
        end += 1;
    }
    (sql[start..end].to_ascii_lowercase(), start, end)
}

/// 文本搜索改写的结构停词（操作数边界判定）。
fn is_ts_stopword(w: &str) -> bool {
    matches!(
        w,
        "and"
            | "or"
            | "on"
            | "where"
            | "join"
            | "from"
            | "select"
            | "set"
            | "by"
            | "having"
            | "group"
            | "order"
            | "limit"
            | "offset"
            | "union"
            | "intersect"
            | "except"
            | "returning"
            | "as"
            | "not"
            | "is"
            | "fetch"
            | "window"
            | "natural"
            | "inner"
            | "left"
            | "right"
            | "outer"
            | "cross"
            | "full"
            | "asc"
            | "desc"
            | "nulls"
    )
}

/// ts_rank / ts_rank_cd → match_against(left, right, false)（分数表达式）。
fn rewrite_ts_rank(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    let mut in_squote = false;
    let mut in_dquote = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    while i < n {
        let ch = b[i];
        if !in_block_comment && !in_dquote && !in_squote {
            if !in_line_comment && ch == b'-' && i + 1 < n && b[i + 1] == b'-' {
                in_line_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
            if !in_line_comment && ch == b'/' && i + 1 < n && b[i + 1] == b'*' {
                in_block_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
        }
        if in_line_comment {
            out.push(ch as char);
            if ch == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            out.push(ch as char);
            if ch == b'*' && i + 1 < n && b[i + 1] == b'/' {
                in_block_comment = false;
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if !in_dquote && ch == b'\'' {
            in_squote = !in_squote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' {
            in_dquote = !in_dquote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            let c = sql[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // 探测 ts_rank / ts_rank_cd（词边界 + 后跟 '('）。
        let word_boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if word_boundary {
            let mut matched: Option<&str> = None;
            for name in ["ts_rank", "ts_rank_cd"] {
                let len = name.len();
                if i + len <= n
                    && b[i..i + len].eq_ignore_ascii_case(name.as_bytes())
                    && b[i + len] == b'('
                {
                    matched = Some(name);
                    break;
                }
            }
            if let Some(name) = matched {
                let open = i + name.len();
                if let Some(close) = matching_paren(sql, open) {
                    let args = split_top_level_commas(&sql[open + 1..close]);
                    // PG: ts_rank([weights,] vector, query [, normalization])——
                    // 取最后两个顶层参数作为 (vector, query)。
                    if args.len() >= 2 {
                        let vector = args[args.len() - 2].trim();
                        let query = args[args.len() - 1].trim();
                        out.push_str(&format!(
                            "match_against({}, {}, false)",
                            vector, query
                        ));
                        i = close + 1;
                        continue;
                    }
                    // 参数不足：原样保留（交下游诚实拒绝）。
                }
            }
        }
        let c = sql[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::rewrite_pg_fulltext as rw;

    #[test]
    fn to_tsvector_stripped() {
        assert_eq!(
            rw("SELECT to_tsvector(body) FROM docs"),
            "SELECT body FROM docs"
        );
    }

    /// plan65 S17：`@@` 是**双语义**操作符——全文检索（`tsvector @@ tsquery`）
    /// 与 SQL/JSON jsonpath 谓词（`jsonb @@ jsonpath`）。右操作数为 `'$…'`
    /// 字面量即 jsonpath，本层必须原样放过（交给 df_jsonop 改写成
    /// jsonpath_op_match）；旧行为无条件改成 match_against，吞掉 40 条
    /// jsonb.slt `@@` 断言。
    #[test]
    fn at_at_jsonpath_left_alone() {
        for sql in [
            "SELECT j FROM t WHERE j @@ '$.a == 1'",
            "SELECT j FROM t WHERE j @@ 'exists($.a)'",
            "SELECT j FROM t WHERE j @@ 'exists($ ? (@.a == null))'",
            "SELECT j FROM t WHERE j @@ 'strict $.a'",
            // 字面量前置的谓词（jsonb.slt:2241 实锚）
            "SELECT count(*) FROM testjsonb WHERE j @@ '\"CC\" == $.wait'",
        ] {
            assert_eq!(rw(sql), sql, "jsonpath @@ 应原样放过");
        }
        // tsquery 侧不受影响（不以 $ 开头）
        assert!(rw("SELECT * FROM docs WHERE body @@ 'cat'").contains("match_against"));
    }

    #[test]
    fn to_tsquery_stripped() {
        assert_eq!(
            rw("SELECT to_tsquery('cat dog') FROM docs"),
            "SELECT 'cat dog' FROM docs"
        );
        assert_eq!(
            rw("SELECT plainto_tsquery('cat dog') FROM docs"),
            "SELECT 'cat dog' FROM docs"
        );
        assert_eq!(
            rw("SELECT phraseto_tsquery('cat dog') FROM docs"),
            "SELECT 'cat dog' FROM docs"
        );
    }

    #[test]
    fn match_operator_simple() {
        // col @@ 'query' → match_against(col, 'query', false) > 0
        assert_eq!(
            rw("SELECT * FROM docs WHERE body @@ 'cat'"),
            "SELECT * FROM docs WHERE match_against(body, 'cat', false) > 0"
        );
    }

    #[test]
    fn match_operator_with_wrappers() {
        // to_tsvector(col) @@ to_tsquery('q') → match_against(col, 'q', false) > 0
        assert_eq!(
            rw("SELECT * FROM docs WHERE to_tsvector(body) @@ to_tsquery('cat')"),
            "SELECT * FROM docs WHERE match_against(body, 'cat', false) > 0"
        );
    }

    #[test]
    fn match_operator_and_context() {
        // AND 上下文：右操作数边界停在 AND。
        assert_eq!(
            rw("SELECT * FROM docs WHERE body @@ 'cat' AND id = 1"),
            "SELECT * FROM docs WHERE match_against(body, 'cat', false) > 0 AND id = 1"
        );
    }

    #[test]
    fn match_operator_qualified_column() {
        assert_eq!(
            rw("SELECT * FROM docs d WHERE d.body @@ 'cat' OR d.title @@ 'dog'"),
            "SELECT * FROM docs d WHERE match_against(d.body, 'cat', false) > 0 OR match_against(d.title, 'dog', false) > 0"
        );
    }

    #[test]
    fn match_operator_query_literal_with_paren() {
        // 查询字符串体内的 ) 不被误判为操作数边界。
        assert_eq!(
            rw("SELECT * FROM docs WHERE body @@ 'cat) dog' AND id = 1"),
            "SELECT * FROM docs WHERE match_against(body, 'cat) dog', false) > 0 AND id = 1"
        );
    }

    #[test]
    fn ts_rank_rewritten() {
        assert_eq!(
            rw("SELECT ts_rank(body, 'cat') FROM docs"),
            "SELECT match_against(body, 'cat', false) FROM docs"
        );
        // 三参数形态（weights, vector, query）→ 取最后两个。
        assert_eq!(
            rw("SELECT ts_rank('{0.1,0.2}', body, 'cat') FROM docs"),
            "SELECT match_against(body, 'cat', false) FROM docs"
        );
        assert_eq!(
            rw("SELECT ts_rank_cd(body, 'cat') FROM docs ORDER BY 1 DESC"),
            "SELECT match_against(body, 'cat', false) FROM docs ORDER BY 1 DESC"
        );
    }

    #[test]
    fn string_literal_tsvector_untouched() {
        // 字符串体内的 to_tsvector 字样不改写。
        assert_eq!(
            rw("SELECT 'to_tsvector(x) @@ y' FROM docs"),
            "SELECT 'to_tsvector(x) @@ y' FROM docs"
        );
    }

    #[test]
    fn no_fulltext_keyword_noop() {
        // 不含全文检索关键字零扰动。
        let sql = "SELECT a FROM t WHERE b = 'to_tsvector'";
        assert_eq!(rw(sql), sql);
    }

    #[test]
    fn nested_wrapper_stripped() {
        // 嵌套包裹（罕见但应支持）。
        assert_eq!(
            rw("SELECT to_tsvector(to_tsquery('x')) FROM docs"),
            "SELECT 'x' FROM docs"
        );
    }
}
