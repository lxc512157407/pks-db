//! PG `array(<subquery>)` 构造器 → 标量子查询聚合（plan65 S22）。
//!
//! 断点：sqlparser 把 `array(select 1 as a)` 解析成普通函数调用
//! `Function{name: array, args: Subquery(..)}`（探针实锚），DF 无同名函数 →
//! `Invalid function 'array'`（json.slt:205 实锚）。
//!
//! 改写（语义等价形）：
//!   array(<subquery>)  →  (select array_agg(__c) from (<subquery>) __pks_arrx(__c))
//!
//! `__pks_arrx(__c)` 用派生表列别名给唯一输出列命名——不需要静态解析子查询
//! 投影列的别名/表达式名（那正是原投影形态多样、不可靠的地方）。
//!
//! 窄化（诚实拒绝，不改写）：
//! - 子查询非纯投影 SELECT（顶层含 FROM/WHERE/GROUP/ORDER/LIMIT/UNION/
//!   EXCEPT/INTERSECT/HAVING）→ 跳过：FROM 提升会改变可见作用域语义；
//! - 投影含顶层逗号（多列）→ 跳过：PG 对多列 `ARRAY(subquery)` 本就报错，
//!   静默取首列 = 产出错的数；
//! - `ARRAY[...]` 字面量形态不在此层（rewrite_array_constructor 负责）。
//!
//! 引号/注释感知，未命中零扰动。

/// 引号感知改写入口。未命中零扰动。
pub fn rewrite_array_subquery(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("ARRAY") || !upper.contains("SELECT") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut seg = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted(b, i, c);
            continue;
        }
        // 词界上的 ARRAY（排除 myarray / array_agg 等标识符内部）
        if (c == b'A' || c == b'a')
            && i + 5 <= b.len()
            && b[i..i + 5].eq_ignore_ascii_case(b"ARRAY")
            && (i == 0 || !is_ident_byte(b[i - 1]))
            && (i + 5 >= b.len() || !is_ident_byte(b[i + 5]))
        {
            let mut j = i + 5;
            while j < b.len() && (b[j] as char).is_ascii_whitespace() {
                j += 1;
            }
            // `ARRAY[...]` 字面量交给 rewrite_array_constructor；只接 `(`
            if j < b.len() && b[j] == b'(' {
                if let Some(close) = matching_paren(b, j) {
                    let inner = &sql[j + 1..close];
                    if let Some(new_expr) = rewrite_simple_select(inner) {
                        out.push_str(&sql[seg..i]);
                        out.push_str(&new_expr);
                        i = close + 1;
                        seg = i;
                        continue;
                    }
                }
            }
            i += 5;
            continue;
        }
        i += 1;
    }
    out.push_str(&sql[seg..]);
    out
}

/// `select <单表达式列>`（无 FROM/WHERE/…、无顶层逗号）→ 聚合子查询文本。
fn rewrite_simple_select(inner: &str) -> Option<String> {
    let t = inner.trim();
    let head = t.get(..6)?;
    if !head.eq_ignore_ascii_case("select") {
        return None;
    }
    // 词界：select 后必须是空白或行尾
    let rest_raw = &t[6..];
    if !rest_raw.starts_with(|c: char| c.is_ascii_whitespace()) {
        return None;
    }
    let body = rest_raw.trim();
    if body.is_empty() {
        return None;
    }
    if has_top_level_token(body, &["FROM", "WHERE", "GROUP", "ORDER", "LIMIT", "HAVING", "UNION", "EXCEPT", "INTERSECT", "WINDOW", "QUALIFY"]) {
        return None;
    }
    if has_top_level_char(body, b',') {
        return None;
    }
    let sub = t;
    Some(format!(
        "(select array_agg(__c) from ({sub}) __pks_arrx(__c))"
    ))
}

/// 顶层（括号深度 0、引号外）是否出现保留词（词界匹配）。
fn has_top_level_token(s: &str, kws: &[&str]) -> bool {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted(b, i, c);
            continue;
        }
        match c {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && c.is_ascii_alphabetic() => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = &s[start..i];
                if kws.iter().any(|k| word.eq_ignore_ascii_case(k)) {
                    return true;
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// 顶层（括号深度 0、引号外）是否出现某字节。
fn has_top_level_char(s: &str, target: u8) -> bool {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted(b, i, c);
            continue;
        }
        match c {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && c == target => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

fn matching_paren(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = open + 1;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted(b, i, c);
            continue;
        }
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn skip_quoted(b: &[u8], start: usize, q: u8) -> usize {
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == q {
            if q == 0x27 && i + 1 < b.len() && b[i + 1] == 0x27 {
                i += 2;
                continue;
            }
            if q == b'"' && i + 1 < b.len() && b[i + 1] == b'"' {
                i += 2;
                continue;
            }
            return i + 1;
        }
        if q == 0x27 && b[i] == b'\\' && i + 1 < b.len() {
            i += 2;
            continue;
        }
        i += 1;
    }
    b.len()
}

#[cfg(test)]
mod tests {
    use super::rewrite_array_subquery;

    #[test]
    fn simple_select_becomes_agg_subquery() {
        // json.slt:205 实锚
        let out = rewrite_array_subquery("SELECT array_to_json(array(select 1 as a))");
        assert_eq!(
            out,
            "SELECT array_to_json((select array_agg(__c) from (select 1 as a) __pks_arrx(__c)))"
        );
    }

    #[test]
    fn array_literal_untouched() {
        let sql = "SELECT array_to_json(ARRAY[1,2,3])";
        assert_eq!(rewrite_array_subquery(sql), sql);
    }

    #[test]
    fn select_with_from_honest_reject() {
        let sql = "SELECT array(SELECT x FROM t)";
        assert_eq!(rewrite_array_subquery(sql), sql);
    }

    #[test]
    fn multi_column_honest_reject() {
        let sql = "SELECT array(SELECT 1 AS a, 2 AS b)";
        assert_eq!(rewrite_array_subquery(sql), sql);
    }

    #[test]
    fn nested_parens_and_quotes_ok() {
        let out = rewrite_array_subquery("SELECT array(SELECT (1+2) AS a)");
        assert!(out.contains("array_agg(__c)"), "got {out}");
        assert!(out.contains("(SELECT (1+2) AS a) __pks_arrx(__c)"), "got {out}");
    }

    #[test]
    fn array_agg_untouched() {
        let sql = "SELECT array_agg(x) FROM t";
        assert_eq!(rewrite_array_subquery(sql), sql);
    }

    #[test]
    fn bare_ident_named_array_untouched() {
        let sql = "SELECT myarray(1) FROM t";
        assert_eq!(rewrite_array_subquery(sql), sql);
    }
}
