//! `FROM repeat(<v>, <n>) <alias>` 行生成形态 → 派生表（BATCH-123）。
//!
//! 断点：PG 的 `FROM repeat('xyzzy', 500) s` 是 SRF 行生成（500 行、每行
//! 'xyzzy'、别名 s 即列名）；DF 只认 `repeat` 标量函数，FROM 位报
//! `table function 'repeat' not found`（jsonb.slt:4306 实锚，INSERT 断供
//! 级联 `test_json[id]` 两断言空跑）。
//!
//! 改写（语义等价形）：
//!   FROM repeat(<v>, <n>) s
//!   → FROM (SELECT repeat(<v>, 1) AS value FROM generate_series(1, <n>)) s
//!
//! 单列派生表别名 s 与 S14 的「表函数别名当标量」折叠（df_aliasrow 的
//! tf_aliases）同宿——下游裸 `s` 引用由该 pass 折成 `s.value`，与
//! generate_series 形态完全一致。
//!
//! 窄化（诚实拒绝）：仅 FROM 位置（前置词为 FROM 或 `,`，后随别名标识符）；
//! 标量表达式位的 `repeat(...)` 不触碰（那是标量函数，DF 原生支持）。
//! 引号/注释感知，未命中零扰动。

/// 引号感知改写入口。未命中零扰动。
pub fn rewrite_from_repeat(sql: &str) -> String {
    let up = sql.to_ascii_uppercase();
    if !up.contains("REPEAT") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 48);
    let mut seg = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted(b, i, c);
            continue;
        }
        // 词边界 repeat
        if (c == b'R' || c == b'r')
            && i + 6 <= b.len()
            && b[i..i + 6].eq_ignore_ascii_case(b"REPEAT")
            && (i == 0 || !is_ident_byte(b[i - 1]))
            && i + 6 < b.len()
            && b[i + 6] == b'('
        {
            if let Some(new_text) = try_rewrite_from_position(b, i, sql) {
                out.push_str(&sql[seg..i]);
                out.push_str(&new_text);
                i += 6;
                // 跳过已消耗的整个 repeat(...) + 别名（try 里算好终点）
                i = find_resume(b, i);
                seg = i;
                continue;
            }
            i += 6;
            continue;
        }
        i += 1;
    }
    out.push_str(&sql[seg..]);
    out
}

/// 在 `pos`（指向 repeat 的 r）尝试匹配 FROM 位置形态。
/// 命中返回替换文本（含派生表），终点由 [`find_resume`] 另算。
fn try_rewrite_from_position(b: &[u8], pos: usize, sql: &str) -> Option<String> {
    // 前置词必须是 FROM 或顶层逗号（FROM 位置）
    let mut k = pos;
    while k > 0 && (b[k - 1] as char).is_ascii_whitespace() {
        k -= 1;
    }
    let prefix_ok = (k >= 4 && b[k - 4..k].eq_ignore_ascii_case(b"FROM"))
        || (k >= 1 && b[k - 1] == b',');
    if !prefix_ok {
        return None;
    }
    // 实参区：<v>, <n>
    let open = pos + 6;
    let close = matching_paren(b, open)?;
    let inner = &sql[open + 1..close];
    let (value_expr, count_expr) = split_top_comma(inner)?;
    if value_expr.trim().is_empty() || count_expr.trim().is_empty() {
        return None;
    }
    // 实参内不得再有括号嵌套（保守：复杂表达式不接）
    if value_expr.contains('(') || count_expr.contains('(') {
        return None;
    }
    // 后随别名标识符
    let mut a = close + 1;
    while a < b.len() && (b[a] as char).is_ascii_whitespace() {
        a += 1;
    }
    let alias_start = a;
    while a < b.len() && is_ident_byte(b[a]) {
        a += 1;
    }
    if a == alias_start {
        return None;
    }
    let alias = &sql[alias_start..a];
    // 别名后不得直接跟别的表（JOIN/ON/WHERE/;/) 等均可——别名后是词边界即成
    if a < b.len() && is_ident_byte(b[a]) {
        return None;
    }
    let v = value_expr.trim();
    let n = count_expr.trim();
    Some(format!(
        "(SELECT repeat({v}, 1) AS value FROM generate_series(1, {n})) {alias}"
    ))
}

/// repeat( 起点到别名结束的终点（try_rewrite 已判过形态成立才调用）。
fn find_resume(b: &[u8], from: usize) -> usize {
    let open = from + 6;
    let Some(close) = matching_paren(b, open) else {
        return from;
    };
    let mut a = close + 1;
    while a < b.len() && (b[a] as char).is_ascii_whitespace() {
        a += 1;
    }
    while a < b.len() && is_ident_byte(b[a]) {
        a += 1;
    }
    a
}

/// 顶层逗号二分（引号感知、深度 0）。
fn split_top_comma(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    for (i, &c) in b.iter().enumerate() {
        match c {
            0x27 | b'"' | b'`' => {}
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                return Some((&s[..i], &s[i + 1..]));
            }
            _ => {}
        }
    }
    None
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
    use super::rewrite_from_repeat;

    #[test]
    fn from_repeat_becomes_derived_table() {
        // jsonb.slt:4306 实锚
        let out = rewrite_from_repeat(
            "insert into test_jsonb_subscript select s, ('{\"' || s || '\": \"bar\"}')::jsonb from repeat('xyzzy', 500) s",
        );
        assert!(
            out.contains("(SELECT repeat('xyzzy', 1) AS value FROM generate_series(1, 500)) s"),
            "got {out}"
        );
    }

    #[test]
    fn scalar_repeat_untouched() {
        // 标量位（非 FROM 位置）不触碰
        let sql = "SELECT repeat('ab', 3)";
        assert_eq!(rewrite_from_repeat(sql), sql);
    }

    #[test]
    fn repeat_without_alias_honest_reject() {
        let sql = "SELECT * FROM repeat('ab', 3)";
        assert_eq!(rewrite_from_repeat(sql), sql);
    }

    #[test]
    fn nested_paren_args_honest_reject() {
        let sql = "SELECT 1 FROM repeat(upper('ab'), 3) s";
        assert_eq!(rewrite_from_repeat(sql), sql);
    }

    #[test]
    fn repeat_ident_untouched() {
        let sql = "SELECT my_repeat(1) FROM t";
        assert_eq!(rewrite_from_repeat(sql), sql);
    }
}
