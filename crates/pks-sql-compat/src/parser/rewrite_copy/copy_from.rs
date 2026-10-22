//! COPY FROM 方言改写（自 rewrite_copy.rs 1:1 下沉）：read_csv/read_parquet/read_arrow 重写。

//! COPY TO/FROM 方言改写（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::super::rewrite_files::{percent_encode, split_top_level_args};
use super::super::rewrite_partition::{matching_paren, split_top_level_commas};

/// DuckDB `COPY ... FROM` 选项方言转写（2026-09-14）。
/// DF 55 sqlparser 不支持 COPY FROM 语法，需要转写为 INSERT + 表函数。
///
/// 转换逻辑：
/// - `COPY t FROM 'x.arrow' (FORMAT ARROW)` → `INSERT INTO t SELECT * FROM read_arrow('x.arrow')`
/// - `COPY t FROM 'x.parquet' (FORMAT PARQUET)` → `INSERT INTO t SELECT * FROM read_parquet('x.parquet')`
/// - `COPY t FROM 'x.csv' (FORMAT CSV)` → `INSERT INTO t SELECT * FROM read_csv('x.csv', ...)`
///
/// 支持的格式：arrow, parquet, csv, json
/// 支持的选项：FORMAT, DELIMITER, HEADER, QUOTE, ESCAPE, COMPRESSION
pub fn rewrite_copy_from_dialect(sql: &str) -> String {
    let sql = sql.trim();
    let upper = sql.to_ascii_uppercase();
    let n = sql.len();

    // 快路径：必须以 COPY 开头
    if !upper.starts_with("COPY ") {
        return sql.to_string();
    }

    // 找 " FROM '"（COPY t FROM 'path' 形态）
    // 关键：排除 "COPY (SELECT ... FROM ...)" 子查询形态
    // 正确形态：COPY <table> FROM '<path>'
    // 错误形态：COPY (SELECT ...) FROM ...
    let from_keyword = match upper.find(" FROM '") {
        Some(pos) => {
            // 修复 2026-09-17: pos 来自大写字符串的字节偏移，但切片用原始 sql。
            // 如果 sql 含有多字节字符（如中文、希腊字符），大写后字节位置不再对齐。
            // 必须验证字符边界，否则切在多字节字符中间会 panic。
            if !sql.is_char_boundary(pos) || pos == 0 || !sql.is_char_boundary(pos - 1) {
                return sql.to_string();
            }
            let before_from = &sql[pos - 1..pos];
            // 表名和 FROM 之间必须有空格，比如 "COPY t FROM" 或 "COPY my_table FROM"
            // 排除 "COPY ) FROM" 这种子查询结尾
            if before_from == ")" {
                return sql.to_string();
            }
            // 排除 COPY INTO xxx FROM ... (Snowflake)
            let prev_word_start = sql[..pos - 1].rfind(' ').map(|p| p + 1).unwrap_or(0);
            let prev_word = &sql[prev_word_start..pos - 1].to_uppercase();
            if prev_word == "INTO" {
                return sql.to_string();
            }
            pos
        }
        None => return sql.to_string(),
    };

    let b = sql.as_bytes();

    // 找到 FROM 后的路径字面量
    let path_start = from_keyword + 7; // " FROM '"
    if path_start >= n || b[path_start - 1] != b'\'' {
        return sql.to_string();
    }

    // 找到路径结束位置：进入扫描时已在开引号内（path_start-1 已验证），
    // 故 in_squote 初始为 true——首个闭引号即路径终点。
    let mut path_end = path_start;
    let mut in_squote = true;
    let mut path_end_quote = None;
    while path_end < n {
        let ch = b[path_end];
        if in_squote {
            if ch == b'\'' {
                if path_end + 1 < n && b[path_end + 1] == b'\'' {
                    // 转义的单引号，继续
                    path_end += 2;
                    continue;
                }
                in_squote = false;
                path_end_quote = Some(path_end);
                break;
            }
        } else {
            if ch == b'\'' {
                in_squote = true;
            }
        }
        path_end += 1;
    }

    let Some(quote_pos) = path_end_quote else {
        return sql.to_string();
    };

    let file_path = &sql[path_start..quote_pos];

    // 分析选项块（在路径后面）
    let after_path = quote_pos + 1;
    let mut format = detect_format_from_path(file_path);
    // 可映射进 query 串的选项对（CSV；与 UDTF 契约键名一致）
    let mut query_pairs: Vec<(String, String)> = Vec::new();
    // DuckDB COPY FROM 语义（ncvoter 实锤）：无 HEADER 选项 = header=false
    //（数据首行即数据；read_csv UDTF 嗅探默认会把全文本首行误判表头吃一行）。
    // 显式 HEADER 选项在解析时覆盖此默认。
    let mut header_explicit = false;

    // 查找选项块
    let mut j = after_path;
    while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
        j += 1;
    }

    // 解析选项块：只消费 FORMAT（显式格式声明优先于扩展名推断）。
    // 其余选项（HEADER/DELIMITER/QUOTE/ESCAPE/COMPRESSION）识别后宽容丢弃——
    // read_csv 侧 DF planner 对命名参数按列等值表达式解析（实锤炸点），
    // 路径读得到是硬需求，选项语义差距与 read_csv_table_fn 同款挂账。
    // 无括号尾缀形态（ncvoter 语料实锤）：`FROM 'x.csv' DELIMITER '<TAB>'`——
    // 选项裸跟路径后。合成 `( ... )` 字符串后与括号块走同一解析。
    let synthetic_block: Option<String> = if j < n && b[j] != b'(' {
        let tail = sql[j..].trim().trim_end_matches(';').trim();
        let up = tail.to_ascii_uppercase();
        if ["DELIMITER", "DELIM", "SEP", "HEADER", "NULL", "QUOTE", "SKIP", "COMPRESSION"]
            .iter()
            .any(|kw| up.starts_with(kw))
        {
            Some(format!("({tail})"))
        } else {
            None
        }
    } else {
        None
    };
    if let Some(sb) = &synthetic_block {
        let block = sb.trim_start_matches('(').trim_end_matches(')');
        let opts_raw = split_top_level_args(block)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        for opt in &opts_raw {
            let norm = opt.trim_start_matches('=').trim().to_string();
            let Some((k, v)) = norm.split_once(|c: char| c == ' ' || c == '=') else {
                header_explicit = true;
                    if norm.eq_ignore_ascii_case("HEADER") {
                    query_pairs.push(("header".into(), "true".into()));
                }
                continue;
            };
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('\'').to_string();
            let encodable = |v: &str| !v.is_empty();
            match key.as_str() {
                "HEADER" => {
                    header_explicit = true;
                    query_pairs.push((
                        "header".into(),
                        if val == "0" || val.eq_ignore_ascii_case("false") {
                            "false".into()
                        } else {
                            "true".into()
                        },
                    ));
                }
                "DELIMITER" | "DELIM" | "SEP" => {
                    // 真实分隔字符（含 TAB/'|'）直接进值——UDTF unescape/percent 已兼容
                    if encodable(&val) {
                        query_pairs.push(("delimiter".into(), val));
                    }
                }
                "SKIP" => query_pairs.push(("skip".into(), val)),
                "NULL" => query_pairs.push(("null".into(), val)),
                _ => {}
            }
        }
    }
    if j < n && b[j] == b'(' {
        let block_start = j;
        let mut depth = 0;
        let mut in_squote2 = false;
        let mut block_end = None;
        let mut k = block_start;
        while k < n {
            let ch = b[k];
            if in_squote2 {
                if ch == b'\'' {
                    in_squote2 = false;
                }
                k += 1;
                continue;
            }
            match ch {
                b'\'' => in_squote2 = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        block_end = Some(k);
                        break;
                    }
                }
                _ => {}
            }
            k += 1;
        }

        if let Some(end) = block_end {
            let block = &sql[block_start + 1..end];
            // 字面量感知顶层逗号切分（选项值可含引号内逗号）
            let opts_raw = split_top_level_args(block)
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();

            for opt in &opts_raw {
                let norm = opt.trim_start_matches('=').trim().to_string();
                let Some((k, v)) = norm.split_once(|c: char| c == ' ' || c == '=') else {
                    // 无值布尔形态：HEADER（= true）
                    if norm.eq_ignore_ascii_case("HEADER") {
                        header_explicit = true;
                        query_pairs.push(("header".into(), "true".into()));
                    }
                    continue;
                };
                let key = k.trim().to_ascii_uppercase();
                // trim 后为空但原值非空 = 纯空白字面量（DELIMITER '<TAB>'
                // ncvoter 语料实锤）——保留原值，trim 会把合法单字符空白值
                // （TAB/空格分隔符）抹成空串导致整个选项被 encodable 拒绝丢弃
                let val_trimmed = v.trim();
                let val = if val_trimmed.is_empty() && !v.is_empty() {
                    v
                } else {
                    val_trimmed
                };
                let val = val.trim_matches('\'').to_string();
                // 可编码值：非空且不含 query 串结构符
                let encodable =
                    |v: &str| !v.is_empty() && !v.chars().any(|c| matches!(c, '\'' | '&' | '?' | '#' | '%'));
                match key.as_str() {
                    "FORMAT" => format = val.to_ascii_uppercase(),
                    // AUTO_DETECT FALSE：DuckDB 语义 = 不嗅探 header/类型，全按
                    // 列数读（abac 语料：单行无换行数据，嗅探会把唯一行当
                    // header 吃掉 → 0 行）。透传 UDTF，header 未显式时 false。
                    "AUTO_DETECT" | "AUTO_DETECT_SCHEMA" => {
                        if val == "0" || val.eq_ignore_ascii_case("false") {
                            query_pairs.push(("auto_detect".into(), "false".into()));
                        }
                    }
                    "HEADER" => {
                        header_explicit = true;
                        query_pairs.push((
                            "header".into(),
                            if val == "0" || val.eq_ignore_ascii_case("false") {
                                "false".into()
                            } else {
                                "true".into()
                            },
                        ));
                    }
                    "DELIMITER" | "DELIM" | "SEP" => {
                        // `\t` 两字符原样透传——UDTF unescape_char 还原
                        if encodable(&val) {
                            query_pairs.push(("delimiter".into(), val));
                        }
                    }
                    "QUOTE" if encodable(&val) => query_pairs.push(("quote".into(), val)),
                    "ESCAPE" if encodable(&val) => query_pairs.push(("escape".into(), val)),
                    "NULL" if encodable(&val) => query_pairs.push(("null".into(), val)),
                    "SKIP" => query_pairs.push(("skip".into(), val)),
                    "COMPRESSION" if encodable(&val) => {
                        query_pairs.push(("compression".into(), val.to_ascii_lowercase()))
                    }
                    // 其余选项（NULL/FORCE_NOT_NULL/...）宽容丢弃
                    _ => {}
                }
            }
        }
    }

    // PG regress 数据文件（`.data`）：COPY FROM 未声明 FORMAT 时 PG 语义是
    // **text 格式**（tab 分隔、无 CSV 引号规则），而本仓未知扩展名兜底按
    // DuckDB CSV 逗号分隔——会把 PG 的单列文本行（jsonb.data 每行一条 JSON，
    // 值内含逗号）切碎成多列 → INSERT 列数不匹配（jsonb.slt:10 实锚：整张
    // testjsonb 灌不进数据，后续 ~72 条 count(*) 断言全成假 mismatch）。
    // 此处对 `.data` 补 PG 默认语义（显式 DELIMITER/HEADER 优先）。
    if file_path.to_lowercase().ends_with(".data") {
        if !query_pairs.iter().any(|(k, _)| k == "delimiter") {
            // `\t` 两字符字面量：percent_encode 不碰反斜杠，UDTF 侧
            // unescape_char 还原为真实 tab（与 PG 语料 `DELIMITER '\t'` 同路）。
            query_pairs.push(("delimiter".into(), "\\t".into()));
        }
        if !query_pairs.iter().any(|(k, _)| k == "header") {
            query_pairs.push(("header".into(), "false".into()));
        }
    }

    // 根据格式选择表函数。四种文件格式（arrow/parquet/csv/json）均有本仓 UDTF
    // ——DF 55 有 FileFormat 的格式全部可 COPY FROM SQL 导入。
    // 未知扩展名兜底 CSV（DuckDB COPY FROM 默认 CSV；compression_flag 语料
    // 实锤：`.gzz` 故意 typosquat 扩展名靠 COMPRESSION 选项声明——放弃转写
    // 会让 DF 对 DuckDB 选项形态报 ParserError 连坐整文件）
    let table_fn = match format.as_str() {
        "ARROW" => "read_arrow",
        "PARQUET" => "read_parquet",
        "JSON" | "NDJSON" => "read_json",
        _ => "read_csv",
    };

    // 构建表函数调用（表名 = COPY 与 FROM 之间的标识符，可含 schema 前缀）
    let table_name = sql[4..from_keyword].trim().to_string();

    // CSV 可映射选项编码进路径 query 串（UDTF 契约 `'p?header=0&delim=|'`，
    // 见 read_csv_table_fn 模块头）——UDTF 显式参数优先于嗅探
    let mut args = file_path.to_string();
    if !query_pairs.is_empty() && table_fn == "read_csv" {
        args.push('?');
        args.push_str(
            &query_pairs
                .iter()
                .map(|(k, v)| format!("{k}={}", percent_encode(v)))
                .collect::<Vec<_>>()
                .join("&"),
        );
    }

    format!("INSERT INTO {table_name} SELECT * FROM {table_fn}('{args}')")
}

/// 从文件路径检测格式
fn detect_format_from_path(path: &str) -> String {
    let lower = path.to_lowercase();
    if lower.ends_with(".arrow") || lower.ends_with(".feather") {
        "ARROW".to_string()
    } else if lower.ends_with(".parquet") || lower.ends_with(".pq") {
        "PARQUET".to_string()
    } else if lower.ends_with(".csv") || lower.ends_with(".tsv") || lower.ends_with(".txt") {
        "CSV".to_string()
    } else if lower.ends_with(".json") || lower.ends_with(".ndjson") {
        "JSON".to_string()
    } else {
        String::new()
    }
}
