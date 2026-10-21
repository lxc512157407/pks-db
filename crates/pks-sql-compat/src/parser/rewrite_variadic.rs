//! `json_build_array` / `json_build_object` 的 `VARIADIC` 展开（plan65 S10）。
//!
//! sqlparser 0.62 不认 `VARIADIC` 前缀：`json_build_array(VARIADIC '{}'::text[])`
//! 在 parse 期报 `Expected: ), found: '{…}'`（json.slt:1541-1648 共 14 条 query）。
//!
//! 本层在 parse 前把单参 VARIADIC 形态展开成逐元素实参：
//! - `'<PG 数组文本>'::<类型>[]` → 按类型逐元素字面量（int/数值 → 裸字面量，
//!   text → 引号串；`{{1,4},{2,5}}` 按 PG 行主序**拍平**）；
//! - `make_array(…)::<类型>`（ARRAY[...] 已被前置改写）→ 直接拼接其元素；
//! - `NULL::<类型>[]` → 整个调用替换为 `NULL`（PG 返回 NULL，非空数组）；
//! - build_object 的**键位**恒按文本引号化（PG 把 int 键 cast 成 text；
//!   `'{1,2,3,4}'::int[]` → `{"1" : 2, "3" : 4}`）。
//!
//! 仅处理四个 build 函数且 VARIADIC 为其唯一实参的形态；其余零扰动。

/// 四个目标函数名（大小写不敏感）。
const BUILD_FNS: [&str; 4] = [
    "json_build_array",
    "jsonb_build_array",
    "json_build_object",
    "jsonb_build_object",
];

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 跳过引号串（单/双引号，支持双写转义），返回结束位置之后的下标。
fn skip_quoted(b: &[u8], i: usize) -> usize {
    let q = b[i];
    let mut j = i + 1;
    while j < b.len() {
        if b[j] == q {
            if j + 1 < b.len() && b[j + 1] == q {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    b.len()
}

/// 当前位置是否是指定关键字（大小写不敏感 + 词边界）。
fn word_at(s: &str, i: usize, kw: &str) -> bool {
    let b = s.as_bytes();
    let k = kw.as_bytes();
    if i + k.len() > b.len() || !b[i..i + k.len()].eq_ignore_ascii_case(k) {
        return false;
    }
    let before_ok = i == 0 || !is_word(b[i - 1]);
    let after_ok = i + k.len() == b.len() || !is_word(b[i + k.len()]);
    before_ok && after_ok
}

/// 从 `i` 起找匹配的 `(`/`)`，返回闭括号下标（跳过引号）。
fn matching_paren(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut j = open;
    while j < b.len() {
        match b[j] {
            b'\'' | b'"' => {
                j = skip_quoted(b, j);
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// 从形参位置回找外层调用：返回 (函数名起点, `(` 下标, 函数名小写)。
fn enclosing_call(s: &str, from: usize) -> Option<(usize, usize, String)> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut j = from;
    while j > 0 {
        j -= 1;
        match b[j] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    // 向前读函数名
                    let mut k = j;
                    while k > 0 && (b[k - 1] == b' ' || b[k - 1] == b'\n' || b[k - 1] == b'\t') {
                        k -= 1;
                    }
                    let name_end = k;
                    let mut start = k;
                    while start > 0 && is_word(b[start - 1]) {
                        start -= 1;
                    }
                    if start == name_end {
                        return None;
                    }
                    let name = s[start..name_end].to_ascii_lowercase();
                    return Some((start, j, name));
                }
                depth -= 1;
            }
            b'\'' | b'"' => {
                // 反向跳过引号串：找配对的同引号
                let q = b[j];
                let mut k = j;
                while k > 0 {
                    k -= 1;
                    if b[k] == q {
                        // 粗判双写转义：连续同引号数奇偶
                        let mut n = 1;
                        while k > 0 && b[k - 1] == q {
                            k -= 1;
                            n += 1;
                        }
                        if n % 2 == 1 {
                            j = k;
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// 在顶层找 `::`（引号/花括号外），返回位置。
fn find_top_double_colon(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut in_quote = false;
    while i < b.len() {
        match b[i] {
            b'\'' => in_quote = !in_quote,
            b'"' => in_quote = !in_quote,
            b':' if !in_quote && i + 1 < b.len() && b[i + 1] == b':' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// PG 数组文本 → 拍平的叶子 token（`{{1,4},{2,5}}` → [1,4,2,5]）。
/// 引号元素去引号并解 `\"`/`\\`；不带引号的 `NULL` 保留为 NULL 标记。
fn parse_pg_array_flat(text: &str) -> Vec<String> {
    let t = text.trim();
    let inner = t
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(t);
    let b = inner.as_bytes();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_quote = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_quote {
            if c == b'\\' && i + 1 < b.len() {
                cur.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_quote = false;
                quoted = true;
                i += 1;
                continue;
            }
            cur.push(c as char);
            i += 1;
            continue;
        }
        match c {
            b'"' => {
                in_quote = true;
                i += 1;
            }
            b'{' | b'}' => {
                i += 1;
            }
            b',' => {
                out.push(finish_token(&mut cur, quoted));
                quoted = false;
                i += 1;
            }
            _ => {
                cur.push(c as char);
                i += 1;
            }
        }
    }
    if !cur.is_empty() || quoted {
        out.push(finish_token(&mut cur, quoted));
    }
    out
}

fn finish_token(cur: &mut String, quoted: bool) -> String {
    let t = std::mem::take(cur);
    if quoted {
        return t;
    }
    let t = t.trim().to_string();
    if t.eq_ignore_ascii_case("NULL") {
        "NULL".to_string()
    } else {
        t
    }
}

/// 是否是"数值型"元素类型（裸字面量输出）。
fn numeric_type(type_text: &str) -> bool {
    let t = type_text.to_ascii_lowercase();
    ["int", "bigint", "smallint", "numeric", "decimal", "real", "float", "double", "bool"]
        .iter()
        .any(|k| t.contains(k))
}

/// VARIADIC 展开结果。
enum Expansion {
    /// 逐元素实参文本（替换括号内内容；make_array 形态）。
    Args(String),
    /// 整个调用替换为给定 JSON 文本字面量（字面量数组的常量折叠——
    /// 元素类型/引号口径在改写期即确定，避免 UDF 把 text 元素当 JSON 数）。
    WholeCallLiteral(String),
    /// 整个调用替换为 NULL（`VARIADIC NULL::type[]` 的 PG 语义）。
    WholeCallNull,
}

/// 字面量数组 → PG JSON 文本（json/jsonb 两种渲染口径）。
///
/// - 数组：`["a", "b"]`（两种类型同形）；
/// - 对象：json 口径 `{"k" : v, …}`（冒号两侧空格）、jsonb 口径
///   `{"k": v, …}`（expected/json.out:2145 与 jsonb.out 同段实锚）；
/// - 数值数组元素裸输出，text 数组元素 JSON 串化（`"1"` 而非 1）。
fn json_text_of_array(
    is_object: bool,
    is_jsonb: bool,
    leaves: &[String],
    numeric: bool,
) -> String {
    let val = |leaf: &str| -> String {
        if leaf == "NULL" {
            "null".to_string()
        } else if numeric {
            leaf.to_string()
        } else {
            serde_json::to_string(leaf).unwrap_or_else(|_| format!("\"{leaf}\""))
        }
    };
    if !is_object {
        let items: Vec<String> = leaves.iter().map(|l| val(l)).collect();
        return format!("[{}]", items.join(", "));
    }
    let mut parts = Vec::new();
    let mut i = 0;
    while i + 1 < leaves.len() {
        let key = serde_json::to_string(&leaves[i]).unwrap_or_default();
        let sep = if is_jsonb { ": " } else { " : " };
        parts.push(format!("{key}{sep}{}", val(&leaves[i + 1])));
        i += 2;
    }
    format!("{{{}}}", parts.join(", "))
}

/// 把 VARIADIC 实参展开为逐元素字面量；None = 不处理（原样保留）。
fn expand_variadic(name: &str, arg: &str) -> Option<Expansion> {
    let t = arg.trim();
    let (value_text, type_text) = match find_top_double_colon(t) {
        Some(p) => (t[..p].trim(), t[p + 2..].trim()),
        None => (t, ""),
    };
    // NULL 数组 → 整个调用替换为 NULL（PG 语义）。
    if value_text.eq_ignore_ascii_case("NULL") {
        return Some(Expansion::WholeCallNull);
    }
    // ARRAY[...] 已被前置改写为 make_array(...)：直接拼接其元素。
    if value_text.to_ascii_lowercase().starts_with("make_array(")
        && value_text.ends_with(')')
    {
        let inner = &value_text["make_array(".len()..value_text.len() - 1];
        return Some(Expansion::Args(inner.trim().to_string()));
    }
    // '...' 数组文本字面量 → 常量折叠成 JSON 文本（元素全为字面量）。
    let vt = value_text.trim();
    if vt.len() >= 2 && vt.starts_with('\'') && vt.ends_with('\'') {
        let raw = &vt[1..vt.len() - 1];
        let leaves = parse_pg_array_flat(&raw.replace("''", "'"));
        let is_object = name.ends_with("_object");
        let is_jsonb = name.starts_with("jsonb_");
        let numeric = numeric_type(type_text);
        return Some(Expansion::WholeCallLiteral(json_text_of_array(
            is_object, is_jsonb, &leaves, numeric,
        )));
    }
    None
}

fn quote_sql_text(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn rewrite_once(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\'' || b[i] == b'"' {
            i = skip_quoted(b, i);
            continue;
        }
        if word_at(sql, i, "VARIADIC") {
            if let Some((_call_start, paren, name)) = enclosing_call(sql, i) {
                if BUILD_FNS.contains(&name.as_str()) {
                    if let Some(close) = matching_paren(b, paren) {
                        let arg = &sql[i + "VARIADIC".len()..close];
                        match expand_variadic(&name, arg) {
                            Some(Expansion::Args(repl)) => {
                                return format!("{}({}){}", &sql[..paren], repl, &sql[close + 1..]);
                            }
                            Some(Expansion::WholeCallLiteral(lit)) => {
                                return format!(
                                    "{}{}{}",
                                    &sql[.._call_start],
                                    quote_sql_text(&lit),
                                    &sql[close + 1..]
                                );
                            }
                            Some(Expansion::WholeCallNull) => {
                                return format!("{}NULL{}", &sql[.._call_start], &sql[close + 1..]);
                            }
                            None => {}
                        }
                    }
                }
            }
            i += "VARIADIC".len();
            continue;
        }
        i += 1;
    }
    sql.to_string()
}

/// 入口：循环到不动点（多个 VARIADIC 参数）。
pub fn rewrite_variadic(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("VARIADIC") {
        return sql.to_string();
    }
    let mut cur = sql.to_string();
    loop {
        let next = rewrite_once(&cur);
        if next == cur {
            return next;
        }
        cur = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_text_array() {
        let out = rewrite_variadic("SELECT json_build_array(VARIADIC '{a,b,c}'::text[])");
        assert_eq!(out, "SELECT '[\"a\", \"b\", \"c\"]'");
    }

    #[test]
    fn expands_int_flat() {
        let out = rewrite_variadic(
            "SELECT json_build_array(VARIADIC '{{1,4},{2,5},{3,6}}'::int[][])",
        );
        assert_eq!(out, "SELECT '[1, 4, 2, 5, 3, 6]'");
    }

    #[test]
    fn object_keys_are_quoted() {
        let out = rewrite_variadic(
            "SELECT json_build_object(VARIADIC '{1,2,3,4}'::int[])",
        );
        assert_eq!(out, "SELECT '{\"1\" : 2, \"3\" : 4}'");
    }

    #[test]
    fn jsonb_object_uses_compact_colon() {
        let out = rewrite_variadic(
            "SELECT jsonb_build_object(VARIADIC '{1,2,3,4}'::int[])",
        );
        assert_eq!(out, "SELECT '{\"1\": 2, \"3\": 4}'");
    }

    #[test]
    fn empty_array_folds() {
        let out = rewrite_variadic("SELECT json_build_array(VARIADIC '{}'::text[])");
        assert_eq!(out, "SELECT '[]'");
    }

    #[test]
    fn null_array_becomes_null() {
        let out = rewrite_variadic("SELECT json_build_object(VARIADIC NULL::text[])");
        assert_eq!(out, "SELECT NULL");
    }

    #[test]
    fn make_array_form_spliced() {
        let out = rewrite_variadic(
            "SELECT json_build_array(VARIADIC make_array('a', NULL)::text[])",
        );
        assert_eq!(out, "SELECT json_build_array('a', NULL)");
    }

    #[test]
    fn parse_sql_accepts_variadic_forms() {
        // 端到端锚：绕不过 parse_sql 前缀管线（语料原文含行尾注释与分号）。
        for sql in [
            "SELECT json_build_array(VARIADIC '{1,2,3,4}'::text[]); -- ok",
            "SELECT json_build_object(VARIADIC '{{1,4},{2,5},{3,6}}'::int[][]); -- ok",
            "SELECT json_build_object(VARIADIC NULL::text[]); -- ok",
            "SELECT json_build_array(VARIADIC ARRAY['a', NULL]::text[]); -- ok",
        ] {
            assert!(
                crate::parser::parse_sql(sql).is_ok(),
                "parse 失败: {sql} → {:?}",
                rewrite_variadic(sql)
            );
        }
    }
}
