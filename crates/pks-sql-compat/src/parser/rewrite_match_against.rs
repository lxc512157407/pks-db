//! MATCH AGAINST 改写（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::rewrite_partition::{matching_paren, split_top_level_commas};

/// MySQL `MATCH (c1[, c2...]) AGAINST ('query' [IN BOOLEAN MODE])` →
/// WHERE 面改写 `match_against(...) > 0`，投影/排序面改写裸 `match_against(...)`。
/// 判据：MATCH...AGAINST 前最近的非空白 token 是 WHERE/AND/OR/ON/`(` 等谓词
/// 上下文 → 补 `> 0`；否则（投影列表/ORDER BY）保持分数表达式。
/// （BATCH-29，28 条 "Unsupported ast node: MatchAgainst"）。sqlparser 能解析
/// （MatchAgainst AST 存在）但 DF sqltorel 不认（not_impl）——文本层改写成
/// UDF 调用绕过 AST 短板（B13 双引号/B16 函数降级同款先例）。语料全部
/// statement ok 块，只求过滤/排序不报错；计分语义见 match_against_udf。
/// 手写词法扫描（同文件 9 个改写函数同款风格，不引入 regex 依赖）。
pub fn rewrite_match_against(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("MATCH") || !upper.contains("AGAINST") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;

    fn word_at(b: &[u8], i: usize, n: usize, w: &[u8]) -> bool {
        i + w.len() <= n && b[i..i + w.len()].eq_ignore_ascii_case(w)
    }
    fn skip_ws(b: &[u8], mut i: usize, n: usize) -> usize {
        while i < n && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r') {
            i += 1;
        }
        i
    }
    fn word_boundary_ok(b: &[u8], i: usize, wlen: usize) -> bool {
        let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let after = i + wlen;
        let after_ok = after >= b.len() || !(b[after].is_ascii_alphanumeric() || b[after] == b'_');
        before_ok && after_ok
    }

    while i < n {
        // 字符串体跳过（引号内的 MATCH 字样不改写）
        if b[i] == b'\'' {
            out.push(b[i] as char);
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    out.push(b[i] as char);
                    out.push(b[i + 1] as char);
                    i += 2;
                    continue;
                }
                out.push(b[i] as char);
                let is_close = b[i] == b'\'';
                i += 1;
                if is_close {
                    break;
                }
            }
            continue;
        }
        // MATCH ... AGAINST (...) → match_against(...)
        if word_at(b, i, n, b"MATCH")
            && word_boundary_ok(b, i, 5)
        {
            let p = skip_ws(b, i + 5, n);
            if p < n && b[p] == b'(' {
                // 找闭括号（列清单不嵌套）
                if let Some(close) = b[p + 1..].iter().position(|&c| c == b')') {
                    let close = p + 1 + close;
                    let cols = &sql[p + 1..close];
                    let a = skip_ws(b, close + 1, n);
                    if word_at(b, a, n, b"AGAINST") && word_boundary_ok(b, a, 7) {
                        let q0 = skip_ws(b, a + 7, n);
                        if q0 < n && b[q0] == b'(' {
                            let v = skip_ws(b, q0 + 1, n);
                            if v < n && b[v] == b'\'' {
                                // 取完整引号串（'' 转义感知）
                                let mut e = v + 1;
                                while e < n {
                                    if b[e] == b'\\' && e + 1 < n {
                                        e += 2;
                                        continue;
                                    }
                                    if b[e] == b'\'' {
                                        // '' 翻倍转义？
                                        if e + 1 < n && b[e + 1] == b'\'' {
                                            e += 2;
                                            continue;
                                        }
                                        break;
                                    }
                                    e += 1;
                                }
                                if e < n {
                                    // e 指向闭引号；向后取模式修饰与闭括号
                                    let m = skip_ws(b, e + 1, n);
                                    let (mode_true, after_close) = if word_at(b, m, n, b"IN")
                                        && word_boundary_ok(b, m, 2)
                                    {
                                        let m2 = skip_ws(b, m + 2, n);
                                        if word_at(b, m2, n, b"BOOLEAN") {
                                            let m3 = skip_ws(b, m2 + 7, n);
                                            if word_at(b, m3, n, b"MODE") {
                                                let m4 = skip_ws(b, m3 + 4, n);
                                                if m4 < n && b[m4] == b')' {
                                                    (true, m4)
                                                } else {
                                                    (false, usize::MAX)
                                                }
                                            } else {
                                                (false, usize::MAX)
                                            }
                                        } else {
                                            (false, usize::MAX)
                                        }
                                    } else if m < n && b[m] == b')' {
                                        (false, m)
                                    } else {
                                        (false, usize::MAX)
                                    };
                                    if after_close != usize::MAX {
                                        let q_lit = &sql[v..=e];
                                        let flag = if mode_true { "true" } else { "false" };
                                        let call = format!(
                                            "match_against({}, {}, {})",
                                            cols.trim(),
                                            q_lit,
                                            flag
                                        );
                                        // 谓词上下文判据：MATCH 前最近的非空白
                                        // token 是 WHERE/AND/OR/ON → 输出 `> 0`
                                        //（DF 拒绝非布尔 filter 谓词）；投影/
                                        // ORDER BY/FORMAT(...) 位置保持分数表达式。
                                        let prev_trimmed = out.trim_end();
                                        let is_predicate_ctx = {
                                            let p = prev_trimmed;
                                            let ends_kw = |kw: &str| {
                                                let up = p.to_ascii_uppercase();
                                                up.ends_with(kw)
                                                    && up[..up.len() - kw.len()]
                                                        .chars()
                                                        .next_back()
                                                        .map(|c| {
                                                            !(c.is_ascii_alphanumeric()
                                                                || c == '_')
                                                        })
                                                        .unwrap_or(true)
                                            };
                                            ends_kw("WHERE")
                                                || ends_kw("AND")
                                                || ends_kw("OR")
                                                || ends_kw("ON")
                                        };
                                        if is_predicate_ctx {
                                            out.push_str(&call);
                                            out.push_str(" > 0");
                                        } else {
                                            out.push_str(&call);
                                        }
                                        i = after_close + 1;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // 默认：拷贝当前字符（ASCII 直接推，多字节安全：按 char 重建）
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn rewrite_date_interval_elevation(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("INTERVAL") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;
    while i < n {
        // 匹配 `DATE '`（大小写不敏感，前边界=非字母数字/行首）
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let date_lit = word_start
            && i + 6 <= n
            && b[i..i + 4].eq_ignore_ascii_case(b"DATE")
            && b[i + 4] == b' '
            && b[i + 5] == b'\'';
        if !date_lit {
            let ch = sql[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // 日期字面量：DATE '<yyyy-mm-dd>'（开引号 + 10 字节日期 + 闭引号）
        let lit_start = i;
        let quote1 = i + 5;
        let closing_quote = quote1 + 11; // 10 字节日期后的闭引号位置
        if closing_quote >= n || b[closing_quote] != b'\'' {
            // 形态不符原样拷贝到引号后
            out.push_str(&sql[i..quote1 + 1]);
            i = quote1 + 1;
            continue;
        }
        let date_end = closing_quote + 1; // 闭引号后一位
        // 跳过空白找 ± 操作符
        let mut j = date_end;
        while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
            j += 1;
        }
        let is_add = j < n && (b[j] == b'+' || b[j] == b'-');
        let mut k = j + 1;
        while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
            k += 1;
        }
        let is_interval = k + 8 <= n && b[k..k + 8].eq_ignore_ascii_case(b"INTERVAL");
        if !is_add || !is_interval {
            // 非 DATE±INTERVAL 形态：原样拷贝字面量本体
            out.push_str(&sql[lit_start..date_end]);
            i = date_end;
            continue;
        }
        // 改写：DATE '<d>' → CAST(DATE '<d>' AS TIMESTAMP)
        out.push_str("CAST(");
        out.push_str(&sql[lit_start..date_end]);
        out.push_str(" AS TIMESTAMP)");
        // 操作符与 INTERVAL 原样拷贝
        out.push_str(&sql[date_end..k + 8]);
        i = k + 8;
    }
    out
}

/// 表函数无别名形态列名对齐（2026-09-09，DuckDB 语料 topn 82 条连坐根因）：
/// DuckDB `range(N)`/`generate_series(N)` 无别名引用时输出列名 = 函数名
/// （`SELECT range FROM range(5)`），DF 同形态输出列名 = `range()`（带括号）——
/// 引用 `range` 直接 Schema error（topn/test_top_n_nulls_small 实锤：
/// `No field named range. Valid fields are "range()"`，CTAS setup 失败连坐
/// 全文件 39 条 query）。
/// 转写：`FROM range(...)`（无别名）→ `FROM range(...) AS __pks_tfn(range)`
/// ——显式列别名把 DF 输出列名钉回 DuckDB 口径。已有别名（`tbl(i)`/`AS t`）不动。
/// 快路径：SQL 不含 range/generate_series 关键字时零开销原样返回。
pub fn rewrite_table_function_column_aliases(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    let has_range = upper.contains("RANGE(") || upper.contains("GENERATE_SERIES(");
    // 快路径只判表函数存在；FROM 检测留给主循环（contains(" FROM ") 会漏掉
    // 换行/行首/`(`紧跟的 FROM 形态，如 `select x\nfrom range(5)`）
    if !has_range {
        return sql.to_string();
    }
    const TFNS: [&str; 2] = ["range", "generate_series"];
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 48);
    let mut i = 0usize;
    // 字符串字面量状态：字面量内不做任何转写（'…FROM range(5)…' 是数据不是 SQL）
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < n {
        let ch = b[i];
        if !in_dquote && ch == b'\'' {
            in_squote = !in_squote;
            out.push(sql[i..].chars().next().unwrap());
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' {
            in_dquote = !in_dquote;
            out.push(sql[i..].chars().next().unwrap());
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            let c = sql[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // 在 `FROM ` / `JOIN ` 词边界后探测表函数名。词边界：关键字前是行首或
        // 非标识符字符（防 `xfrom range` 误命中；FROM/JOIN 前的引用不转写）。
        // JOIN 同形（2026-09-13 扩展）：`t1 JOIN range(5)` 无别名同输出列名错位。
        let word_boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let at_from = word_boundary
            && i + 5 <= n
            && b[i..i + 5].eq_ignore_ascii_case(b"FROM ");
        let at_join = word_boundary
            && i + 5 <= n
            && b[i..i + 5].eq_ignore_ascii_case(b"JOIN ");
        if at_from || at_join {
            out.push_str(&sql[i..i + 5]);
            i += 5;
            // 跳过空白
            while i < n && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r') {
                out.push(b[i] as char);
                i += 1;
            }
            // 探测表函数名（大小写不敏感，后跟 `(`）
            let mut matched: Option<(usize, &str)> = None; // (name_end, fn_name)
            for tf in TFNS {
                let len = tf.len();
                if i + len < n
                    && b[i..i + len].eq_ignore_ascii_case(tf.as_bytes())
                    && b[i + len] == b'('
                {
                    matched = Some((i + len, tf));
                    break;
                }
            }
            let Some((name_end, tf_name)) = matched else {
                continue;
            };
            // 找匹配右括号（range 可带多层参数嵌套；字符串字面量内括号不算）
            let mut depth = 1usize;
            let mut j = name_end + 1;
            let mut in_quote = false;
            while j < n {
                match b[j] {
                    b'\'' => in_quote = !in_quote,
                    b'(' if !in_quote => depth += 1,
                    b')' if !in_quote => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if depth != 0 {
                continue; // 括号不配对：不转写，交给解析器报错
            }
            let close = j + 1; // 右括号后一位
            // 检查后续 token：已有别名（标识符 / AS x / tbl(col)）则不转写。
            // 别名判定（2026-09-13 修正）：读取完整标识符 token 后查非别名
            // 关键字集——原"标识符起始字符即有别名"把 WHERE/ON/GROUP/UNION 等
            // SQL 子句关键字全部误判为别名，`FROM range(1000) WHERE ...` /
            // `JOIN range(5) ON ...` 形态全漏转写（JOIN 扩展测试实锤）。
            let mut k = close;
            while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
                k += 1;
            }
            // 读完整标识符（无符号关键字形态；数字/逗号/分号/EOF 都不是别名）
            let mut tok_end = k;
            while tok_end < n
                && (b[tok_end].is_ascii_alphanumeric() || b[tok_end] == b'_')
            {
                tok_end += 1;
            }
            let tok = sql.get(k..tok_end).unwrap_or("");
            // 子句/连接关键字不是别名（右括号后跟这些词 = 无别名形态）
            const NON_ALIAS_KWS: [&str; 22] = [
                "where", "on", "group", "order", "by", "union", "except", "intersect",
                "limit", "offset", "having", "join", "cross", "left", "right", "inner",
                "outer", "full", "natural", "window", "returning", "for",
            ];
            let tok_lower = tok.to_ascii_lowercase();
            let is_kw = tok_lower.len() == tok.len() && NON_ALIAS_KWS.contains(&tok_lower.as_str());
            // 别名 = 标识符起始但非子句关键字（含 AS x / tbl(i) / LATERAL 形态；
            // 引号标识符 `"x"` 恒为别名）
            let has_alias = k < n
                && (b[k] == b'"'
                    || (tok_end > k && !is_kw));
            if has_alias {
                // 已有别名：原样拷贝
                out.push_str(&sql[i..close]);
                i = close;
                continue;
            }
            // 无别名：插入列别名，把输出列名钉回函数名（DuckDB 口径）
            out.push_str(&sql[i..close]);
            out.push_str(" AS __pks_tfn(");
            out.push_str(tf_name);
            out.push(')');
            i = close;
            continue;
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
