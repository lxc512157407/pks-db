//! UPDATE `SET col[sub] = v` 文本改写（plan65 S8b）。
//!
//! sqlparser 的 UPDATE SET 目标只接受标识符：`set test_json['a'] = '1'`
//! 直接报 `Expected: =, found: [`（PG jsonb 下标赋值段 35 条语句）。
//! 本层在 parse 前做最小文本改写（链式下标逐段展开）：
//!   `<col>[<s1>][<s2>]… = <rhs>`
//!   → `<col> = pks_jsonb_subscript_set_path(<col>, <s1>, <s2>, …, <rhs>)`
//! 其余形态（普通赋值 / SET 列表其它列 / WHERE 里的下标读）原样保留——
//! 下标**读**由 router/df_jsonop 的 AST 改写负责，两者互不重叠。
//!
//! 扫描器全程引号/括号/注释感知；未命中零扰动（返回原串）。

/// 是否标识符字符（关键字边界判定）。
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 在顶层（括号深度 0、引号/注释外）找关键字；返回字节下标。
fn find_top_keyword(s: &str, kw: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let k = kw.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < bytes.len() {
        let c = bytes[i];
        if in_squote {
            if c == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_squote = false;
            }
            i += 1;
            continue;
        }
        if in_dquote {
            if c == b'"' {
                in_dquote = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => {
                in_squote = true;
                i += 1;
                continue;
            }
            b'"' => {
                in_dquote = true;
                i += 1;
                continue;
            }
            b'-' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                match s[i..].find('\n') {
                    Some(j) => {
                        i += j;
                        continue;
                    }
                    None => return None,
                }
            }
            b'(' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0 && i + k.len() <= bytes.len() {
            let before_ok = i == 0 || !is_word(bytes[i - 1]);
            let after_ok = i + k.len() == bytes.len() || !is_word(bytes[i + k.len()]);
            if before_ok
                && after_ok
                && bytes[i..i + k.len()].eq_ignore_ascii_case(k)
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// 顶层逗号切分（引号/括号感知）。
fn split_top_level_commas(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < bytes.len() {
        let c = bytes[i];
        if in_squote {
            if c == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_squote = false;
            }
            i += 1;
            continue;
        }
        if in_dquote {
            if c == b'"' {
                in_dquote = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_squote = true,
            b'"' => in_dquote = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// 顶层 `=` 下标（跳过 `=>` / `<=` / `>=` / `!=` / `==`）。
fn find_top_eq(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < bytes.len() {
        let c = bytes[i];
        if in_squote {
            if c == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_squote = false;
            }
            i += 1;
            continue;
        }
        if in_dquote {
            if c == b'"' {
                in_dquote = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_squote = true,
            b'"' => in_dquote = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = if i + 1 < bytes.len() {
                    bytes[i + 1]
                } else {
                    0
                };
                if !matches!(prev, b'<' | b'>' | b'!' | b'=')
                    && !matches!(next, b'=' | b'>')
                {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 顶层 `[` 下标（引号/括号感知；lhs 里不应有嵌套）。
fn find_top_open_bracket(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut in_squote = false;
    for (i, &c) in bytes.iter().enumerate() {
        match c {
            b'\'' => in_squote = !in_squote,
            b'[' if !in_squote => return Some(i),
            _ => {}
        }
    }
    None
}

/// `col[s1][s2]…` → (col, [s1, s2, …])；非该形态返回 None。
fn parse_target(lhs: &str) -> Option<(String, Vec<String>)> {
    let t = lhs.trim();
    if !t.ends_with(']') {
        return None;
    }
    let open = find_top_open_bracket(t)?;
    let col = t[..open].trim();
    if col.is_empty() {
        return None;
    }
    let ident_ok = col
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    if !ident_ok {
        return None;
    }
    // 逐段剥 `[sub]`（每段内不允许再出现括号/方括号）。
    let mut rest = &t[open..];
    let mut subs: Vec<String> = Vec::new();
    while !rest.is_empty() {
        let r = rest.strip_prefix('[')?;
        let close = r.find(']')?;
        let sub = r[..close].trim();
        if sub.is_empty() {
            return None;
        }
        subs.push(sub.to_string());
        rest = r[close + 1..].trim_start();
    }
    (!subs.is_empty()).then(|| (col.to_string(), subs))
}

fn rewrite_one_assignment(part: &str) -> Option<String> {
    let eq = find_top_eq(part)?;
    let lhs = part[..eq].trim();
    let rhs = part[eq + 1..].trim();
    let (col, subs) = parse_target(lhs)?;
    let path = subs.join(", ");
    Some(format!(
        " {col} = pks_jsonb_subscript_set_path({col}, {path}, {rhs})"
    ))
}

/// UPDATE 的 SET 列表里，带下标的目标改写为函数赋值；未命中返回原串。
pub fn rewrite_jsonb_subscript_assign(sql: &str) -> String {
    let trimmed = sql.trim_start();
    if !trimmed
        .get(..6)
        .map(|h| h.eq_ignore_ascii_case("UPDATE"))
        .unwrap_or(false)
        || !sql.contains('[')
    {
        return sql.to_string();
    }
    let Some(set_at) = find_top_keyword(sql, "SET") else {
        return sql.to_string();
    };
    let body_start = set_at + 3;
    let mut end = sql.len();
    for kw in ["WHERE", "RETURNING", "FROM", "ORDER", "LIMIT"] {
        if let Some(p) = find_top_keyword(&sql[body_start..], kw) {
            end = end.min(body_start + p);
        }
    }
    let body = &sql[body_start..end];
    let mut changed = false;
    let new_parts: Vec<String> = split_top_level_commas(body)
        .into_iter()
        .map(|p| match rewrite_one_assignment(p) {
            Some(n) => {
                changed = true;
                n
            }
            None => p.to_string(),
        })
        .collect();
    if !changed {
        return sql.to_string();
    }
    format!("{}{}{}", &sql[..body_start], new_parts.join(","), &sql[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_key_and_index_targets() {
        let out = rewrite_jsonb_subscript_assign(
            "update t set test_json['a'] = '1' where id = 1",
        );
        assert!(
            out.contains("pks_jsonb_subscript_set_path(test_json, 'a', '1')"),
            "{out}"
        );
    }

    #[test]
    fn rewrites_chained_targets() {
        let out = rewrite_jsonb_subscript_assign(
            "update t set test_json['a'][0]['b'] = '1' where id = 1",
        );
        assert!(
            out.contains("pks_jsonb_subscript_set_path(test_json, 'a', 0, 'b', '1')"),
            "{out}"
        );
    }

    #[test]
    fn keeps_plain_and_multi_assignments() {
        let sql = "update t set a = 1, b = 2 where id = 3";
        assert_eq!(rewrite_jsonb_subscript_assign(sql), sql);
    }

    #[test]
    fn multi_set_with_subscript() {
        let out = rewrite_jsonb_subscript_assign(
            "UPDATE t SET a = 1, j[0] = '{\"x\": 1}' WHERE id = 2",
        );
        assert!(out.contains("a = 1"), "{out}");
        assert!(
            out.contains("pks_jsonb_subscript_set_path(j, 0, '{\"x\": 1}')"),
            "{out}"
        );
        assert!(out.contains("WHERE id = 2"), "{out}");
    }

    #[test]
    fn ignores_select_subscript() {
        let sql = "select ('[1]'::jsonb)[0]";
        assert_eq!(rewrite_jsonb_subscript_assign(sql), sql);
    }

    /// BATCH-123：`SET test_json[id] = v`（标识符下标，jsonb.slt:4313 实锚）
    /// 与字面量下标同款承接——pks_jsonb_subscript_set_path 的键实参收文本，
    /// 标识符列值运行时即文本。
    #[test]
    fn ident_key_assign_expanded() {
        let out = rewrite_jsonb_subscript_assign(
            "UPDATE test_jsonb_subscript SET test_json[id] = '\"baz\"'",
        );
        assert!(
            out.contains("test_json = pks_jsonb_subscript_set_path(test_json, id, '\"baz\"')"),
            "got {out}"
        );
    }
}
