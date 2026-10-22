//! PG `'…'::text[]` 数组字面量 cast → `make_array(…)`（plan65 S22）。
//!
//! 断点：PksDialect 对 `?| '{}'::text[]` 在 `'{}'` 后的 `[` 报
//! "No infix parser for token LBracket"（探针实锚），语句进不了 AST，
//! df_jsonop 的 `QuestionPipe → jsonb_exists_any` 改写无从发生。
//! `?|/ ?&` 右参的 `ARRAY[..]` 形态已由 rewrite_array_constructor 前置
//! 转 make_array（df_jsonop.rs:1155 注释实锚）；本层补字符串承载形态：
//!
//!   jsonb '…' ?| '{}'::text[]   →   jsonb '…' ?| make_array()
//!   jsonb '…' ?& '{a,b}'::text[] → jsonb '…' ?& make_array('a','b')
//!
//! PG `{'a','b'}` 数组字面量语法在此处只有字符串元素族（text[]），按顶层
//! 逗号切分、去引号（`"a,b"` 引号位内逗号不切）。窄化判据：引号感知下
//! `?|`/`?&` 之后（可隔空白）紧跟 `'…'::text[]`。其余位置的
//! `'…'::text[]`（如函数实参）不触碰——rewrite_variadic 已有同款窄化先例。
//!
//! 引号/注释感知，未命中零扰动。

/// 引号感知改写入口。未命中零扰动。
pub fn rewrite_pg_array_cast(sql: &str) -> String {
    if !sql.contains('?') || !sql.contains("::text[]") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut seg = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted(b, i, c);
            continue;
        }
        // 任意非引号位置识别 `?|`/`?&`（含语句开头/标识符后形态）。
        if c == b'?' && i + 1 < b.len() && (b[i + 1] == b'|' || b[i + 1] == b'&') {
            if let Some((repl_end, replacement)) = try_match_op_array(b, i + 2, sql) {
                out.push_str(&sql[seg..i]);
                out.push_str(&sql[i..i + 2]); // 保操作符
                out.push_str(&replacement);
                i = repl_end;
                seg = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&sql[seg..]);
    out
}

/// 在 `pos` 处尝试匹配 `'…'::text[]`（pos 指向操作符之后的字节）。
/// 命中返回（消耗终点，替换文本 ` make_array(…)`）。
fn try_match_op_array(b: &[u8], pos: usize, sql: &str) -> Option<(usize, String)> {
    let mut i = pos;
    while i < b.len() && (b[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    if i >= b.len() || b[i] != 0x27 {
        return None;
    }
    let lit_end = skip_quoted(b, i, 0x27);
    let lit = &sql[i + 1..lit_end - 1];
    // 必须紧跟 ::text[]（可隔空白）
    let mut j = lit_end;
    while j < b.len() && (b[j] as char).is_ascii_whitespace() {
        j += 1;
    }
    let rest = &sql[j..];
    if rest.len() < 8 || !rest[..8].eq_ignore_ascii_case("::text[]") {
        return None;
    }
    let elems = parse_pg_text_array(lit);
    let mut call = String::from(" make_array(");
    for (n, e) in elems.iter().enumerate() {
        if n > 0 {
            call.push_str(", ");
        }
        call.push('\'');
        // 字面量内的单引号按 SQL 惯例翻倍（PG 数组文本里 ' 成对出现于引号位）
        call.push_str(&e.replace('\'', "''"));
        call.push('\'');
    }
    call.push(')');
    Some((j + 8, call))
}

/// PG text 数组字面量 `{a,b,"c,d"}` → 元素列表。空 `{}` → 空表。
fn parse_pg_text_array(lit: &str) -> Vec<String> {
    let t = lit.trim();
    if !t.starts_with('{') || !t.ends_with('}') {
        return Vec::new();
    }
    let inner = &t[1..t.len() - 1];
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                in_quotes = false;
            } else {
                cur.push(c);
            }
            continue;
        }
        match c {
            '"' => in_quotes = true,
            ',' => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    out.push(cur);
    // `{}` → 空（尾推了一次空串）
    if out.len() == 1 && out[0].is_empty() && inner.is_empty() {
        out.clear();
    }
    // PG 裸 NULL 元素
    out.iter()
        .map(|e| {
            if e.eq_ignore_ascii_case("null") && !e.is_empty() {
                String::new()
            } else {
                e.clone()
            }
        })
        .collect()
}

fn skip_quoted(b: &[u8], start: usize, q: u8) -> usize {
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == q {
            if q == 0x27 && i + 1 < b.len() && b[i + 1] == 0x27 {
                i += 2; // SQL '' 转义
                continue;
            }
            if q == b'"' && i + 1 < b.len() && b[i + 1] == b'"' {
                i += 2;
                continue;
            }
            return i + 1;
        }
        if q == 0x27 && b[i] == b'\\' && i + 1 < b.len() {
            i += 2; // 反斜杠转义（PG E'' 形态；普通 '' 少见，保守跳过）
            continue;
        }
        i += 1;
    }
    b.len()
}

#[cfg(test)]
mod tests {
    use super::rewrite_pg_array_cast;

    #[test]
    fn empty_text_array_becomes_make_array() {
        let out = rewrite_pg_array_cast("SELECT jsonb '{\"a\":null, \"b\":\"qq\"}' ?| '{}'::text[]");
        assert!(out.contains("?| make_array()"), "got {out}");
        assert!(!out.contains("::text[]"), "got {out}");
    }

    #[test]
    fn question_and_with_elements() {
        let out = rewrite_pg_array_cast("SELECT j ?& '{a,b}'::text[] FROM t j");
        assert_eq!(out, "SELECT j ?& make_array('a', 'b') FROM t j");
    }

    #[test]
    fn quoted_comma_element_not_split() {
        let out = rewrite_pg_array_cast("SELECT j ?| '{\"a,b\",c}'::text[] FROM t j");
        assert!(out.contains("make_array('a,b', 'c')"), "got {out}");
    }

    #[test]
    fn non_array_position_untouched() {
        let sql = "SELECT f('{}'::text[]) FROM t WHERE j ? 'a'";
        assert_eq!(rewrite_pg_array_cast(sql), sql);
    }

    #[test]
    fn no_hit_zero_perturbation() {
        let sql = "SELECT j ?| ARRAY['a','b'] FROM t j";
        assert_eq!(rewrite_pg_array_cast(sql), sql);
    }
}
