//! plan71 ㉘：FETCH 方向词无 count 补全——sqlparser 0.62 的 `BACKWARD`/
//! `FORWARD` 后**必**跟数字（`limit: Some(parse_number_value()?)`），PG
//! 允许省略（缺省 = 1 行）。tuplesort.slt:241 起 12 条实锚：
//! ParserError "Expected: a concrete value, found: FROM"——语句进不了
//! AST，router 的 `Statement::Fetch` 分发（handle_fetch 游标推进）无从
//! 触发，只能落 DF 兜底再报错。文本层补 ` 1`，语义与 PG 缺省一致
//! （fetch_window 收 Backward{limit:1} ≡ Prior 单行回退）。
//! NEXT/PRIOR/FIRST/LAST 无 count 形态 sqlparser 已原生支持，无需处理。

/// 补全入口。未命中零扰动（返回原文本）。
pub fn rewrite_fetch_direction(sql: &str) -> String {
    let up = sql.to_ascii_uppercase();
    if !(up.contains("BACKWARD") || up.contains("FORWARD")) || !up.contains("FETCH") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut work = String::with_capacity(sql.len() + 2);
    let mut changed = false;
    let mut in_q = false;
    let mut i = 0usize;
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let dirs: [(&[u8], usize); 2] = [(b"BACKWARD", 8), (b"FORWARD", 7)];
    while i < b.len() {
        let ch = b[i];
        if ch == 0x27_u8 {
            in_q = !in_q;
            work.push(ch as char);
            i += 1;
            continue;
        }
        if !in_q {
            let mut matched = false;
            for (word, wlen) in dirs {
                if i + wlen <= b.len()
                    && b[i..i + wlen].eq_ignore_ascii_case(word)
                    && (i == 0 || !is_ident(b[i - 1]))
                    && (i + wlen >= b.len() || !is_ident(b[i + wlen]))
                {
                    let mut j = i + wlen;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let rest_up = sql[j..].to_ascii_uppercase();
                    if rest_up.starts_with("FROM") || rest_up.starts_with("IN ") || rest_up == "IN" {
                        work.push_str(&sql[i..i + wlen]);
                        work.push_str(" 1");
                        i += wlen;
                        changed = true;
                        matched = true;
                    }
                    break;
                }
            }
            if matched {
                continue;
            }
        }
        let ch_len = sql[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        if ch_len == 1 {
            work.push(ch as char);
        } else {
            work.push_str(&sql[i..i + ch_len]);
        }
        i += ch_len;
    }
    if changed {
        work
    } else {
        sql.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::rewrite_fetch_direction;

    #[test]
    fn backward_no_count() {
        assert_eq!(
            rewrite_fetch_direction("FETCH BACKWARD FROM c;"),
            "FETCH BACKWARD 1 FROM c;"
        );
    }

    #[test]
    fn backward_with_count_untouched() {
        assert_eq!(
            rewrite_fetch_direction("FETCH BACKWARD 2 FROM c;"),
            "FETCH BACKWARD 2 FROM c;"
        );
    }

    #[test]
    fn backward_all_untouched() {
        assert_eq!(
            rewrite_fetch_direction("FETCH BACKWARD ALL FROM c;"),
            "FETCH BACKWARD ALL FROM c;"
        );
    }

    #[test]
    fn quoted_literal_untouched() {
        let sql = "SELECT 'BACKWARD FROM x' FROM t;";
        assert_eq!(rewrite_fetch_direction(sql), sql);
    }

    #[test]
    fn forward_no_count() {
        assert_eq!(
            rewrite_fetch_direction("fetch forward in c1;"),
            "fetch forward 1 in c1;"
        );
    }
}
