//! `GENERATED ... AS IDENTITY (options)` 括号参数顺序归一（BATCH-99）。
//!
//! 背景：sqlparser 0.62 的 `parse_create_sequence_options` 是**单遍顺序
//! 匹配**（INCREMENT → MINVALUE → MAXVALUE → START → CACHE → CYCLE，
//! 不循环）。PG 语料里 identity 常见写法 `(start with 7 increment by 5)`
//! START 在前 → START 分支消费后 INCREMENT 残留 →
//! `ParserError("Expected: ), found: increment")`（identity.slt itest3
//! 实锚）。上游修复无时间表，本层在 parse 前把括号内选项**按解析器期望的
//! 顺序重排**（INCREMENT 最前），语义等价（选项间无顺序依赖）。
//!
//! 窄化边界：仅匹配 `AS IDENTITY (` 起的括号块，且块内只含
//! `increment/minvalue/maxvalue/start/cache/cycle/by/with/no` 关键字与
//! 数字/逗号（防误伤含表达式的其他括号）；引号感知。未命中零扰动。
//! `CREATE SEQUENCE` 语句不受影响（其选项列表外层无括号包裹，
//! 不匹配 `AS IDENTITY (` 锚点）。

/// 把所有 `AS IDENTITY (opts)` 括号块内的选项重排为
/// `increment …, minvalue …, maxvalue …, start …, cache …, cycle`。
pub fn rewrite_identity_options_order(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("IDENTITY") {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len());
    let b = sql.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    while i < n {
        // 引号块原样透传（单/双引号，'' 转义感知）
        if b[i] == b'\'' || b[i] == b'"' {
            let q = b[i];
            let mut j = i + 1;
            while j < n {
                if b[j] == q {
                    if j + 1 < n && b[j + 1] == q {
                        j += 2;
                        continue;
                    }
                    j += 1;
                    break;
                }
                j += 1;
            }
            out.push_str(&sql[i..j.min(n)]);
            i = j.min(n);
            continue;
        }
        // 找 `AS IDENTITY` 词序列（大小写不敏感，词边界）
        if word_at(b, i, n, b"AS") && boundary(b, i, 2, n) {
            let mut j = i + 2;
            j = skip_ws(b, j, n);
            if word_at(b, j, n, b"IDENTITY") && boundary(b, j, 8, n) {
                let after_ident = j + 8;
                let k = skip_ws(b, after_ident, n);
                if k < n && b[k] == b'(' {
                    // 找配对右括号
                    if let Some(close) = matching_paren_from(b, k) {
                        let inner = &sql[k + 1..close];
                        if is_pure_sequence_options(inner) {
                            let reordered = reorder_options(inner);
                            out.push_str(&sql[i..k + 1]);
                            out.push_str(&reordered);
                            out.push(')');
                            i = close + 1;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = sql[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn word_at(b: &[u8], i: usize, n: usize, w: &[u8]) -> bool {
    i + w.len() <= n && b[i..i + w.len()].eq_ignore_ascii_case(w)
}

/// 词左/右边界：非标识符字符。
fn boundary(b: &[u8], i: usize, wlen: usize, n: usize) -> bool {
    let left_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
    let right = i + wlen;
    let right_ok =
        right >= n || !(b[right].is_ascii_alphanumeric() || b[right] == b'_');
    left_ok && right_ok
}

fn skip_ws(b: &[u8], mut i: usize, n: usize) -> usize {
    while i < n && (b[i] as char).is_whitespace() {
        i += 1;
    }
    i
}

fn matching_paren_from(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (k, &c) in b.iter().enumerate().skip(open) {
        match c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// 括号块只含 sequence 选项关键字 + 数字/逗号/空白/正负号。
fn is_pure_sequence_options(inner: &str) -> bool {
    let ok_kw = [
        "increment", "minvalue", "maxvalue", "start", "cache", "cycle", "by",
        "with", "no",
    ];
    for tok in inner.split(|c: char| c == ',' || c.is_whitespace()) {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        let t_num = t.strip_prefix(['+', '-']).unwrap_or(t);
        if t_num.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if !ok_kw.iter().any(|k| t.eq_ignore_ascii_case(k)) {
            return false;
        }
    }
    true
}

/// 重排：increment → minvalue → maxvalue → start → cache → cycle。
fn reorder_options(inner: &str) -> String {
    let low = inner.to_ascii_lowercase();
    let mut order: Vec<&str> = vec![
        "increment", "minvalue", "maxvalue", "start", "cache", "cycle",
    ];
    // 选项 = 关键字短语 + 其后的数字；短语判定：从当前位置起取到数字 token。
    let tokens: Vec<String> = low
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    // 解析成 (类, 原文片段) —— 按首个数字 token 断句
    let mut segments: Vec<(u8, String)> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut cur_kw: Option<&str> = None;
    let mut idx = 0usize;
    while idx < tokens.len() {
        let t = &tokens[idx];
        let is_num = {
            let tn = t.strip_prefix(['+', '-']).unwrap_or(t);
            !tn.is_empty() && tn.bytes().all(|c| c.is_ascii_digit())
        };
        if is_num {
            // 结束当前片段
            cur.push(t.clone());
            let class = order
                .iter()
                .position(|k| cur_kw == Some(*k))
                .unwrap_or(usize::MAX) as u8;
            segments.push((class.min(5), cur.join(" ")));
            cur.clear();
            cur_kw = None;
        } else {
            // 关键字 token；`no minvalue` / `increment by` 合并同类
            if let Some(kw) = ["no", "by", "with"]
                .iter()
                .find(|k| t.eq_ignore_ascii_case(k))
            {
                cur.push(t.clone());
                idx += 1;
                continue;
            }
            let head = ["increment", "minvalue", "maxvalue", "start", "cache", "cycle"]
                .iter()
                .find(|k| t.starts_with(*k) || k.starts_with(t.as_str()));
            if let Some(kw) = head {
                cur_kw = Some(*kw);
                cur.push(t.clone());
            } else {
                cur.push(t.clone());
            }
        }
        idx += 1;
    }
    if !cur.is_empty() {
        let class = order
            .iter()
            .position(|k| cur_kw == Some(*k))
            .unwrap_or(usize::MAX) as u8;
        segments.push((class.min(5), cur.join(" ")));
    }
    order.clear();
    segments.sort_by_key(|(c, _)| *c);
    segments
        .into_iter()
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorders_start_increment() {
        let out = rewrite_identity_options_order(
            "CREATE TABLE it3 (a smallint generated by default as identity (start with 7 increment by 5), b text)",
        );
        assert!(
            out.contains("identity (increment by 5 start with 7)")
                || out.contains("identity(increment by 5 start with 7)"),
            "got: {out}"
        );
    }

    #[test]
    fn bare_identity_untouched() {
        let sql = "CREATE TABLE it2 (a smallint generated always as identity, b text)";
        assert_eq!(rewrite_identity_options_order(sql), sql);
    }

    #[test]
    fn non_identity_parens_untouched() {
        let sql = "SELECT * FROM t WHERE x IN (start, increment)";
        assert_eq!(rewrite_identity_options_order(sql), sql);
    }

    #[test]
    fn quoted_identity_literal_untouched() {
        let sql = "INSERT INTO t VALUES ('as identity (start 1 increment 2)')";
        assert_eq!(rewrite_identity_options_order(sql), sql);
    }
}


