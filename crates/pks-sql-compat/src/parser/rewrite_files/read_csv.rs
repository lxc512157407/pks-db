//! read_csv 参数改写（自 rewrite_files.rs 1:1 下沉）：命名参数剥离 + UDTF 收口。

//! 文件读取与 FROM 改写组（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::super::rewrite_partition::{matching_paren, split_top_level_commas};
use super::from_file::{named_option_pair, object_option_pair, percent_encode, split_top_level_args};


/// `read_csv`/`read_csv_auto` 命名参数转写（2026-09-13 剥离版；2026-09-14 改
/// query 串编码）。DF planner 把表函数命名参数（`buffer_size=65536`）按**列
/// 等值表达式**解析（列名不传给 UDTF，直接 `No field named buffer_size` 炸在
/// planner 层）——UDTF 无法收命名参数。本转写保留首个路径参数，其余命名参数
/// 编码进路径 query 串（`read_csv('p.csv', header = 0)` →
/// `read_csv('p.csv?header=0')`，UDTF 侧解析契约见 read_csv_table_fn 模块头）；
/// 无法安全编码（值含引号/结构符）的选项维持剥离。
///
/// 保守边界：仅当首参是字符串字面量且函数名匹配时才处理；数组路径
/// （`read_csv(['a.csv','b.csv'])`）保留首元素展开（DF ListingTableUrl 单路径）。
pub fn rewrite_read_csv_args(sql: &str) -> String {
    // 快路径：无 read_csv 调用直接返回
    let up_fast = sql.to_ascii_uppercase();
    if !up_fast.contains("READ_CSV") && !up_fast.contains("SNIFF_CSV") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    // 引号状态（跨调用维护——read_csv('...') 内部还有字符串参数）
    let mut in_squote = false;
    let mut in_dquote = false;
    while i < n {
        let ch = b[i];
        if !in_dquote && ch == b'\'' && !in_squote {
            in_squote = true;
            out.push('\'');
            i += 1;
            continue;
        }
        if in_squote && ch == b'\'' {
            in_squote = false;
            out.push('\'');
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' && !in_dquote {
            in_dquote = true;
            out.push('"');
            i += 1;
            continue;
        }
        if in_dquote && ch == b'"' {
            in_dquote = false;
            out.push('"');
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            out.push(ch as char);
            i += 1;
            continue;
        }
        // 词边界后探测 read_csv / read_csv_auto——函数名后允许空白再 '('
        //（`read_csv_auto ('x', ...)` 空格形态，test_type_candidates 实锤：
        // 不匹配则命名参数漏剥照样炸 planner "No field named ..."）
        let at_word_start = i == 0
            || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let mut matched_len = 0usize;
        if at_word_start && i + 13 <= n && b[i..i + 13].eq_ignore_ascii_case(b"read_csv_auto")
        {
            matched_len = 13;
        } else if at_word_start && i + 9 <= n && b[i..i + 9].eq_ignore_ascii_case(b"sniff_csv")
        {
            matched_len = 9;
        } else if at_word_start && i + 8 <= n && b[i..i + 8].eq_ignore_ascii_case(b"read_csv")
        {
            matched_len = 8;
        }
        if matched_len > 0 {
            // 词尾须是边界（防 read_csv_auto2 / read_csvx 误匹配）
            let after = i + matched_len;
            if after < n && (b[after].is_ascii_alphanumeric() || b[after] == b'_') {
                matched_len = 0;
            }
        }
        if matched_len > 0 {
            let fn_name = &sql[i..i + matched_len];
            // 跳过函数名与 '(' 之间的空白
            let mut open = i + matched_len;
            while open < n && b[open].is_ascii_whitespace() {
                open += 1;
            }
            if open >= n || b[open] != b'(' {
                // 函数名后不是括号（标识符上下文）：原样拷贝
                out.push_str(&sql[i..i + matched_len]);
                i += matched_len;
                continue;
            }
            // 配对右括号（字面量感知）
            let mut depth = 0i32;
            let mut j = open;
            let mut sq = false;
            let mut close = None;
            while j < n {
                let cj = b[j];
                if sq {
                    if cj == b'\'' {
                        sq = false;
                    }
                    j += 1;
                    continue;
                }
                match cj {
                    b'\'' => sq = true,
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let Some(close) = close else {
                // 括号不配对：原样拷贝，交给解析器报错
                out.push_str(&sql[i..i + matched_len]);
                i += matched_len;
                continue;
            };
            let inner = &sql[open + 1..close];
            let mut args_iter = split_top_level_args(inner).into_iter();
            // 取首参（顶层逗号前；字面量感知）
            let first_arg = args_iter.next().unwrap_or_default().trim().to_string();
            // 数组路径形态：['a.csv', 'b.csv', ...] 保留**全部**元素展开成
            // 位置参数（UDTF 逐路径读取；此前只取首元素——glob/list_view 语料
            // 实锤：多文件只读第一个，行数少报 mismatch）
            let array_elems: Option<Vec<String>> = if first_arg.starts_with('[') {
                let inner_arr = first_arg
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_string();
                Some(
                    split_top_level_args(&inner_arr)
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
                        .collect(),
                )
            } else {
                None
            };
            let first_elem = array_elems
                .as_ref()
                .and_then(|v| v.first().cloned())
                .unwrap_or_else(|| first_arg.clone());
            if first_elem.starts_with('\'') {
                // 其余命名参数编码进路径 query 串（UDTF 契约见
                // read_csv_table_fn 模块头：`'p?header=0&delim=|'`）——
                // DF planner 对命名参数按列等值表达式解析直接炸，文本层转写。
                // 无法安全编码（值含引号/分隔符）的选项维持剥离。
                let path_inner: &str = match first_elem
                    .strip_prefix('\'')
                    .and_then(|p| p.strip_suffix('\''))
                {
                    Some(p) => p,
                    None => &first_elem[1..],
                };
                let sep = if path_inner.contains('?') { '&' } else { '?' };
                let mut query = String::new();
                for arg in args_iter {
                    // columns={'col':'TYPE'} 形态：值含引号/结构符，query 串
                    // 安全编码 = 百分号转义（UDTF 侧 percent_decode 还原）
                    if let Some(raw_pair) = object_option_pair(arg.trim()) {
                        if !query.is_empty() {
                            query.push('&');
                        }
                        query.push_str(&raw_pair.0);
                        query.push('=');
                        query.push_str(&percent_encode(&raw_pair.1));
                        continue;
                    }
                    if let Some((k, v)) = named_option_pair(arg.trim()) {
                        if !query.is_empty() {
                            query.push('&');
                        }
                        query.push_str(&k);
                        query.push('=');
                        // 统一百分号转义（dateformat='%m/%d/%Y' 的 % 依赖）
                        query.push_str(&percent_encode(&v));
                    }
                }
                out.push_str(fn_name);
                out.push('(');
                out.push('\'');
                out.push_str(path_inner);
                if !query.is_empty() {
                    out.push(sep);
                    out.push_str(&query);
                }
                out.push('\'');
                // 数组其余元素 → 位置字符串参数
                if let Some(elems) = &array_elems {
                    for e in elems.iter().skip(1) {
                        out.push(',');
                        out.push_str(e);
                    }
                }
                out.push(')');
                i = close + 1;
                continue;
            }
            // 首参非字符串字面量（子查询/列引用等）：不处理
            out.push_str(&sql[i..close + 1]);
            i = close + 1;
            continue;
        }
        out.push(ch as char);
        i += 1;
    }
    out
}
