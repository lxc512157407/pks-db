//! 批次三改写：把 PG 的 SIMILAR 子串 / SIMILAR TO 语法改写到对应的 `pks_*` UDF。
//!
//! 触发面（均属 DataFusion 原生不识别的语法）：
//! - `SUBSTRING(x SIMILAR p ESCAPE e)` / `SUBSTRING(x FROM p FOR e)` → `pks_substring_similar(x, p, e)`
//!   （SIMILAR 子串提取，含 `escape_char + '"'` 捕获定界）。
//! - `SUBSTRING(x FROM p)`（p 为字符串字面量）→ `pks_substring_regex(x, p)`（POSIX 正则子串）。
//! - `x SIMILAR TO p [ESCAPE e]` → `pks_similar_to(x, p, <escape>)`（`<escape>`：`NULL`=默认`\`，
//!   `''`/`NULL` 显式=无转义，否则转义符字面量）。
//!
//! **零回归守卫**：以下情形保持原样（不走改写）——`SUBSTRING(x FROM n FOR n)` 与
//! `SUBSTRING(x FROM n)` 整数形态（DF 已支持）；`SUBSTRING` 解析失败 / 括号不平衡；
//! 以及无法识别的形态。其余 SQL 原样透传。

use std::sync::OnceLock;

use regex::Regex;

/// 找到所有 `SUBSTRING(` 的起始位置（单词边界、大小写不敏感）。
fn substring_starts(sql: &str) -> Vec<usize> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)\bSUBSTRING\s*\(").expect("rewrite substring start"));
    re.find_iter(sql).map(|m| m.start()).collect()
}

/// 从 `open`（指向 `(`）起匹配到右括号，返回其下标；尊重字符串字面量（内含括号不计）。
fn match_paren(sql: &str, open: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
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

/// 在 `inner` 顶层（跳过字符串/嵌套括号）查找关键字 `kw`，返回其 [start,end)。
fn find_top_kw(inner: &str, kw: &str) -> Option<(usize, usize)> {
    let k = kw.to_ascii_uppercase();
    let bytes = inner.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let c = bytes[i];
        if c == b'\'' {
            i += 1;
            while i < n {
                if bytes[i] == b'\'' {
                    if i + 1 < n && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'(' {
            let mut depth = 0i32;
            while i < n {
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            continue;
        }
        // 关键字一律 ASCII，直接在字节层做大小写无关比较：
        // 不能写 `inner[i..i + k.len()]`——逐字节推进时 i 可能落在 UTF-8
        // 多字节字符中间（encoding.slt 的 '¬' 等），切片会 panic：
        // "end byte index 14 is not a char boundary"。
        if i + k.len() <= n && bytes[i..i + k.len()].eq_ignore_ascii_case(k.as_bytes()) {
            let prev_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let next_ok = i + k.len() >= n
                || !(bytes[i + k.len()].is_ascii_alphanumeric() || bytes[i + k.len()] == b'_');
            if prev_ok && next_ok {
                return Some((i, i + k.len()));
            }
        }
        i += 1;
    }
    None
}

/// 改写单个 `SUBSTRING(...)` 的 inner（不含外层括号）。返回 `None` = 不改写（保持原样）。
fn rewrite_one_substring(inner: &str) -> Option<String> {
    let similar = find_top_kw(inner, "SIMILAR");
    let from = find_top_kw(inner, "FROM");
    let escape = find_top_kw(inner, "ESCAPE");
    let for_kw = find_top_kw(inner, "FOR");

    if let Some(s) = similar {
        let str_expr = inner[..s.0].trim();
        let pat_end = escape.map(|e| e.0).unwrap_or(inner.len());
        let pat_expr = inner[s.1..pat_end].trim();
        let esc_expr = match escape {
            Some(e) => inner[e.1..].trim(),
            None => "NULL",
        };
        return Some(format!(
            "pks_substring_similar({str_expr}, {pat_expr}, {esc_expr})"
        ));
    }

    if let Some(f) = from {
        let str_expr = inner[..f.0].trim();
        if let Some(fk) = for_kw {
            let from_expr = inner[f.1..fk.0].trim();
            let for_expr = inner[fk.1..].trim();
            // SUBSTRING(x FROM str FOR str) ⇒ SIMILAR 子串；SUBSTRING(x FROM n FOR n) ⇒ 整数形态（不改写）
            if from_expr.starts_with('\'') {
                return Some(format!(
                    "pks_substring_similar({str_expr}, {from_expr}, {for_expr})"
                ));
            }
            return None;
        }
        let from_expr = inner[f.1..].trim();
        // SUBSTRING(x FROM str) ⇒ POSIX 正则；SUBSTRING(x FROM n) ⇒ 整数形态（不改写）
        if from_expr.starts_with('\'') {
            return Some(format!("pks_substring_regex({str_expr}, {from_expr})"));
        }
        return None;
    }

    None
}

/// `SIMILAR TO` 运算符改写正则（左操作数支持字符串字面量或简单标识符；转义子句可选）。
fn similar_to_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"((?:'(?:[^']|'')*'|[A-Za-z_][A-Za-z0-9_.]*))\s+(?i:similar\s+to)\s+('(?:[^']|'')*')(\s+(?i:escape)\s+('(?:[^']|'')*'|(?i:null)))?",
        )
        .expect("rewrite similar_to regex")
    })
}

/// 改写入口：先处理 `SUBSTRING(...)` 调用，再处理 `SIMILAR TO` 运算符。
pub fn rewrite_substring_similar(sql: &str) -> String {
    // 1) SUBSTRING(...) 调用
    let mut out = String::with_capacity(sql.len());
    let starts = substring_starts(sql);
    let mut last = 0usize;
    for start in starts {
        let open = sql[start..]
            .find('(')
            .map(|o| start + o)
            .expect("substring has '('");
        let close = match match_paren(sql, open) {
            Some(c) => c,
            None => {
                // 括号不平衡：整段原样保留，跳出
                out.push_str(&sql[last..]);
                last = sql.len();
                break;
            }
        };
        out.push_str(&sql[last..start]);
        let inner = &sql[open + 1..close];
        match rewrite_one_substring(inner) {
            Some(rewritten) => out.push_str(&rewritten),
            None => out.push_str(&sql[start..=close]),
        }
        last = close + 1;
    }
    out.push_str(&sql[last..]);

    // 2) SIMILAR TO 运算符
    let re = similar_to_re();
    re.replace_all(&out, |caps: &regex::Captures| {
        let left = &caps[1];
        let pattern = &caps[2];
        let esc = caps.get(4).map(|m| m.as_str());
        let esc_sql = match esc {
            None | Some("NULL") => "NULL",
            Some(s) => s,
        };
        format!("pks_similar_to({left}, {pattern}, {esc_sql})")
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_substring_similar() {
        assert_eq!(
            rewrite_substring_similar(
                "SELECT SUBSTRING('abcdefg' SIMILAR 'a#\"(b_d)#\"%' ESCAPE '#') AS bcd;"
            ),
            "SELECT pks_substring_similar('abcdefg', 'a#\"(b_d)#\"%', '#') AS bcd;"
        );
    }

    #[test]
    fn rewrites_substring_from_for_as_similar() {
        // SUBSTRING(x FROM p FOR e) 字符串形态 ⇒ SIMILAR 子串
        assert_eq!(
            rewrite_substring_similar("SELECT SUBSTRING('abcdefg' FROM 'a#\"(b_d)#\"%' FOR '#') AS bcd;"),
            "SELECT pks_substring_similar('abcdefg', 'a#\"(b_d)#\"%', '#') AS bcd;"
        );
    }

    #[test]
    fn rewrites_substring_from_regex() {
        assert_eq!(
            rewrite_substring_similar("SELECT SUBSTRING('abcdefg' FROM 'c.e') AS cde;"),
            "SELECT pks_substring_regex('abcdefg', 'c.e') AS cde;"
        );
    }

    #[test]
    fn leaves_numeric_substring_untouched() {
        // 整数形态不改写（DF 已支持）
        let sql = "SELECT SUBSTRING('foo' FROM 2 FOR 3) AS s;";
        assert_eq!(rewrite_substring_similar(sql), sql);
    }

    #[test]
    fn rewrites_similar_to() {
        assert_eq!(
            rewrite_substring_similar("SELECT 'abcdefg' SIMILAR TO '_bcd%' AS t;"),
            "SELECT pks_similar_to('abcdefg', '_bcd%', NULL) AS t;"
        );
    }

    #[test]
    fn rewrites_similar_to_with_escape() {
        assert_eq!(
            rewrite_substring_similar(
                "SELECT 'abcd%' SIMILAR TO '_bcd#%' ESCAPE '#' AS t;"
            ),
            "SELECT pks_similar_to('abcd%', '_bcd#%', '#') AS t;"
        );
    }

    #[test]
    fn rewrites_similar_to_escape_null() {
        assert_eq!(
            rewrite_substring_similar(
                "SELECT 'abcdefg' SIMILAR TO '_bcd%' ESCAPE NULL AS n;"
            ),
            "SELECT pks_similar_to('abcdefg', '_bcd%', NULL) AS n;"
        );
    }

    #[test]
    fn rewrites_similar_to_lowercase() {
        // create_view.slt:1065 用小写 similar/escape
        assert_eq!(
            rewrite_substring_similar("substring('foo' similar 'f' escape '#') as ss"),
            "pks_substring_similar('foo', 'f', '#') as ss"
        );
    }

    #[test]
    fn leaves_unrelated_sql_untouched() {
        let sql = "SELECT a, b FROM t WHERE a ~ '^x$' AND c > 1;";
        assert_eq!(rewrite_substring_similar(sql), sql);
    }

    #[test]
    fn handles_nested_parens_in_pattern() {
        // 模式内含 (b_d) 嵌套括号，match_paren 须正确平衡
        let sql = "SELECT SUBSTRING('abcdefg' SIMILAR 'a#\"(b_d)#\"%' ESCAPE '#') AS bcd;";
        assert!(rewrite_substring_similar(sql).contains("pks_substring_similar("));
    }

    #[test]
    fn multibyte_text_does_not_panic_in_find_top_kw() {
        // 回归：2026-11-07 全量 @all 在 encoding.slt 附近崩溃
        // thread 'slt-hardkill-pool' panicked: "end byte index 14 is not a
        // char boundary; it is inside '¬' (bytes 13..15 of string)"。
        // 逐字节推进时 i 可能落在 UTF-8 continuation byte 上，
        // 旧实现 `inner[i..i + k.len()]` 直接 panic。
        // 'é' = 2 bytes，i=1 落在字符中间；必须安全跳过而非崩溃。
        let inner = "é SIMILAR 'x'";
        let hit = find_top_kw(inner, "SIMILAR");
        assert_eq!(hit, Some((3, 10)));
        assert_eq!(find_top_kw(inner, "FROM"), None);
    }

    #[test]
    fn multibyte_literal_substring_survives_rewrite() {
        // 端到端：多字节字面量 + SUBSTRING/SIMILAR 不得 panic，仍正常改写
        let out = rewrite_substring_similar(
            "SELECT SUBSTRING('café' SIMILAR 'c' ESCAPE '#') AS c;",
        );
        assert!(out.contains("pks_substring_similar("), "实际输出: {out}");
        assert!(out.contains("café"), "多字节内容须原样保留: {out}");
    }
}
