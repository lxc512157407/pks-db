//! PG **表函数别名列定义** `AS (col type, …)` → `AS __pks_srf (col, …)`
//! （plan65 S17，2026-10-22）。
//!
//! 形态实锚：`jsonb_populate_record(null::record, '{"x": 776}') AS (x int, y int)`
//! （jsonb.slt:1951 / :2038 / :2053，json.slt 同族共 6 条指纹）——PG 允许
//! `FROM func(...) AS (列定义)` 直接声明返回列；sqlparser 0.62 的
//! `TableAlias` 只收**列名标识符**（无类型），故 `AS (` 落
//! `ParserError("Expected: an identifier after AS, found: (")`，整句进不了
//! AST → 后续列名提示注入（`__pks_cols:`）也无从发生。
//!
//! 改写口径：补一个**匿名别名名** + 剥掉列定义里的类型，只留列名——
//! 语义与 PG 等价（列名即下游可见名；类型信息在本仓无存储语义，
//! 列值一律 Utf8 承载，见 df_jsonop::record_factor_impl）。
//!
//! 窄化（防止误伤 `AS (` 的其他合法形态）：
//! - 必须形如 `) AS (`——前一 token 是**右括号**（表函数调用结尾）。
//!   `CREATE TYPE jbpop AS (a text, …)`（jsonb.slt:1572）与
//!   `CREATE TABLE t AS (SELECT …)` 前一 token 是标识符，不命中。

/// 表函数别名列定义改写（`AS (x int, y int)` → `AS __pks_srf (x, y)`）。
pub fn rewrite_srf_alias_columns(sql: &str) -> String {
    // 便宜预检（未命中零开销）：语料里 `) AS (` 罕见。
    if !sql.contains(") AS (") && !sql.contains(") as (") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n + 16);
    let mut i = 0usize;
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < n {
        let ch = b[i];
        if in_squote {
            out.push(ch as char);
            if ch == b'\'' {
                in_squote = false;
            }
            i += 1;
            continue;
        }
        if in_dquote {
            out.push(ch as char);
            if ch == b'"' {
                in_dquote = false;
            }
            i += 1;
            continue;
        }
        match ch {
            b'\'' => {
                in_squote = true;
                out.push('\'');
                i += 1;
            }
            b'"' => {
                in_dquote = true;
                out.push('"');
                i += 1;
            }
            // 候选起点：右括号 + 空白 + AS + 空白 + 左括号
            b')' => {
                let ws1 = skip_ws(b, i + 1);
                if keyword_at(b, ws1, b"AS") {
                    let after_as = ws1 + 2;
                    let ws2 = skip_ws(b, after_as);
                    if ws2 < n && b[ws2] == b'(' {
                        if let Some(close) = matching_paren(b, ws2) {
                            let inner = &sql[ws2 + 1..close];
                            let cols = split_top_level_commas(inner)
                                .iter()
                                .map(|c| first_ident(c.trim()))
                                .filter(|c| !c.is_empty())
                                .collect::<Vec<_>>();
                            if !cols.is_empty() {
                                out.push(')');
                                out.push_str(&sql[i + 1..ws1]);
                                out.push_str("AS __pks_srf (");
                                out.push_str(&cols.join(", "));
                                out.push(')');
                                i = close + 1;
                                continue;
                            }
                        }
                    }
                }
                out.push(')');
                i += 1;
            }
            _ => {
                out.push(char_at(sql, i));
                i += char_at(sql, i).len_utf8();
            }
        }
    }
    out
}

fn char_at(s: &str, i: usize) -> char {
    s[i..].chars().next().unwrap_or('\0')
}

/// 从 `pos` 起跳过 ASCII 空白（空格/tab/换行/回车）。
fn skip_ws(b: &[u8], mut pos: usize) -> usize {
    while pos < b.len() && matches!(b[pos], b' ' | b'\t' | b'\n' | b'\r') {
        pos += 1;
    }
    pos
}

/// `pos` 处是否为给定关键字（大小写不敏感，且右边界非标识符字符）。
fn keyword_at(b: &[u8], pos: usize, kw: &[u8]) -> bool {
    if pos + kw.len() > b.len() {
        return false;
    }
    if !b[pos..pos + kw.len()]
        .iter()
        .zip(kw)
        .all(|(a, c)| a.eq_ignore_ascii_case(c))
    {
        return false;
    }
    let end = pos + kw.len();
    end >= b.len() || !b[end].is_ascii_alphanumeric() && b[end] != b'_'
}

/// 从 `open`（指向 `(`）找匹配的 `)`（括号深度计数，引号内不计）。
fn matching_paren(b: &[u8], open: usize) -> Option<usize> {
    if b[open] != b'(' {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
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
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 按顶层逗号切分（引号/括号感知）。
fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    let mut in_sq = false;
    for c in s.chars() {
        if in_sq {
            cur.push(c);
            if c == '\'' {
                in_sq = false;
            }
            continue;
        }
        match c {
            '\'' => {
                in_sq = true;
                cur.push(c);
            }
            '(' | '[' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// 列定义段 → 列名（首标识符：`x int` → `x`；`"odd col" text` → 原名）。
fn first_ident(col: &str) -> String {
    let t = col.trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some(rest) = t.strip_prefix('"') {
        // 双引号列名：取到闭合引号（含），保持引用形态
        if let Some(end) = rest.find('"') {
            return t[..end + 2].to_string();
        }
    }
    t.split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or(t)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_func_alias_columns_rewritten() {
        // jsonb.slt:1951 实锚
        assert_eq!(
            rewrite_srf_alias_columns(
                "SELECT * FROM jsonb_populate_record(null::record, '{\"x\": 776}') AS (x int, y int);"
            ),
            "SELECT * FROM jsonb_populate_record(null::record, '{\"x\": 776}') AS __pks_srf (x, y);"
        );
    }

    #[test]
    fn recordset_alias_columns_rewritten() {
        // jsonb.slt:2038 实锚
        assert_eq!(
            rewrite_srf_alias_columns(
                "SELECT * FROM jsonb_populate_recordset(null::record, '[{\"x\": 776}]') AS (x int, y int)"
            ),
            "SELECT * FROM jsonb_populate_recordset(null::record, '[{\"x\": 776}]') AS __pks_srf (x, y)"
        );
    }

    #[test]
    fn create_type_as_untouched() {
        // CREATE TYPE … AS ( 前一 token 是标识符 → 零扰动（jsonb.slt:1572）
        let sql = "CREATE TYPE jbpop AS (a text, b int, c timestamp);";
        assert_eq!(rewrite_srf_alias_columns(sql), sql);
    }

    #[test]
    fn no_as_paren_noop() {
        let sql = "SELECT * FROM t AS x WHERE a = 1";
        assert_eq!(rewrite_srf_alias_columns(sql), sql);
    }

    #[test]
    fn quoted_and_typed_columns() {
        assert_eq!(
            rewrite_srf_alias_columns("SELECT * FROM f(1) AS (\"odd col\" text, b int)"),
            "SELECT * FROM f(1) AS __pks_srf (\"odd col\", b)"
        );
    }

    #[test]
    fn literal_containing_as_paren_untouched() {
        // 字符串字面量内的 ") AS (" 不改写
        let sql = "SELECT 'x) AS (y' FROM t";
        assert_eq!(rewrite_srf_alias_columns(sql), sql);
    }
}
