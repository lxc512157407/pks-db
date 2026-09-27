//! COPY TO 方言改写（自 rewrite_copy.rs 1:1 下沉）：FORMAT 选项/路径/handler。

//! COPY TO/FROM 方言改写（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::super::rewrite_files::{percent_encode, split_top_level_args};
use super::super::rewrite_partition::{matching_paren, split_top_level_commas};


/// DuckDB `COPY ... TO` 选项方言转写（2026-09-13，DuckDB 语料 COPY ParserError
/// 179 条）。DuckDB 语法：`COPY (SELECT..) TO 'path' (FORMAT CSV, DELIMITER
/// '|', HEADER 0)` / `WITH (FORMAT CSV, ...)`；DF 55 语法：`COPY (SELECT..) TO
/// 'path' STORED AS CSV OPTIONS ('format.has_header' 'false', ...)`——选项块
/// 形态完全不同，DF parser 对 DuckDB 形态报 `Expected: end of statement or ;`。
///
/// 文本级转写（sqlparser 的 Copy AST Display 渲染回 PG 形态 DF 同样不认）：
/// 定位 ` TO '<path>'` 后的可选选项块，拆选项映射 FORMAT/HEADER/DELIMITER/
/// QUOTE/ESCAPE/COMPRESSION，无 DF 映射的选项（ROW_GROUP_SIZE/PARQUET_VERSION
/// 等）宽容丢弃。仅处理 TO 方向（FROM 导入方向不重写）。转写未发生返回原文。
pub fn rewrite_copy_to_dialect(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    // 快路径：非 COPY..TO 语句（词边界粗筛——COPY 是语句首关键字）
    if !(upper.starts_with("COPY ") || upper.starts_with("copy ")) {
        return sql.to_string()
    }
    let b = sql.as_bytes();
    let n = b.len();
    // 找 " TO '"（跳过字符串字面量与括号内的 TO——简化：找首个 " TO '" 且
    // 位于深度 0 括号外。COPY (SELECT a FROM t) TO 'p' —— FROM 后无 '，安全。
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut to_pos: Option<usize> = None;
    let mut in_squote = false;
    while i < n {
        let ch = b[i];
        if in_squote {
            if ch == b'\'' {
                in_squote = false;
            }
            i += 1;
            continue;
        }
        match ch {
            b'\'' => in_squote = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {
                if depth == 0
                    && to_pos.is_none()
                    && i + 5 <= n
                    && b[i..i + 4].eq_ignore_ascii_case(b" TO ")
                    && b[i + 4] == b'\''
                {
                    to_pos = Some(i);
                }
            }
        }
        i += 1;
    }
    let Some(to_pos) = to_pos else {
        return sql.to_string() // COPY..FROM 或形态不识别：不重写
    };
    // 路径字面量：'...'（无转义形态）
    let path_start = to_pos + 5; // " TO '"
    let Some(path_rel) = sql[path_start..].find('\'') else {
        return sql.to_string()
    };
    let after_path = path_start + path_rel + 1;
    // 可选项块：`WITH (` 或 `(`（跳过空白）。分号结尾则无选项块。
    let mut j = after_path;
    while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
        j += 1;
    }
    let has_with = j + 5 <= n && b[j..j + 5].eq_ignore_ascii_case(b"WITH ");
    // 无括号尾缀选项（ncvoter 实锤）：`TO 'x.csv' DELIMITER 'A' HEADER`——
    // DF parser 报 ParserError（Expected: end of statement）。合成括号块
    // 走同一选项解析（与 FROM 侧 synthetic_block 同构）。
    let synthetic_tail = if !has_with && j < n && b[j] != b'(' {
        let tail = sql[j..].trim().trim_end_matches(';').trim();
        let up = tail.to_ascii_uppercase();
        if ["DELIMITER", "DELIM", "SEP", "HEADER", "QUOTE", "ESCAPE", "COMPRESSION", "FORMAT"]
            .iter()
            .any(|kw| up.starts_with(kw))
        {
            Some(tail.to_string())
        } else {
            None
        }
    } else {
        None
    };
    let block_start = if has_with {
        let k = j + 5;
        if k < n && b[k] == b'(' {
            k
        } else {
            return sql.to_string()
        }
    } else if let Some(tail) = &synthetic_tail {
        // 借用：合成块不参与下方 block_start..block_end 扫描——直接在此消费
        //（重放与括号块同款逻辑太长；简单法：重写 sql 再走一次？不行。
        // 实操：把 tail 当 block，跳过扫描）
        usize::MAX
    } else if j < n && b[j] == b'(' {
        j
    } else {
        return sql.to_string() // 无选项块：DF 原生支持 COPY..TO，不重写
    };
    // 选项块结束：配对右括号（字面量感知）
    let mut depth2 = 0i32;
    let mut k2 = block_start;
    let mut in_squote2 = false;
    let mut block_end = None;
    while k2 < n {
        let ch = b[k2];
        if in_squote2 {
            if ch == b'\'' {
                in_squote2 = false;
            }
            k2 += 1;
            continue;
        }
        match ch {
            b'\'' => in_squote2 = true,
            b'(' => depth2 += 1,
            b')' => {
                depth2 -= 1;
                if depth2 == 0 {
                    block_end = Some(k2);
                    break;
                }
            }
            _ => {}
        }
        k2 += 1;
    }
    // 括号扫描哨兵：synthetic（usize::MAX）时扫描器必然产 None——合法路径
    let block_end = match block_end {
        Some(e) => e,
        None if block_start == usize::MAX => usize::MAX,
        None => return sql.to_string(),
    };
    // 拆选项（顶层逗号，字面量感知）
    let block_owned: String;
    let synthetic_mode = block_start == usize::MAX;
    let block: &str = if synthetic_mode {
        block_owned = synthetic_tail.clone().unwrap_or_default();
        &block_owned
    } else {
        &sql[block_start + 1..block_end]
    };
    let mut opts_raw: Vec<String> = Vec::new();
    // synthetic 尾缀形态（DuckDB 无括号选项）= KEY value 序列，值可带引号
    //（`DELIMITER 'A' HEADER`——按空格或逗号预切都会把 KEY 与值/引号拆散，
    // ncvoter 实锤空切得 [DELIMITER, 'A', HEADER]）。关键字感知分段：
    // 已知选项关键字出现处开新段，值随段直到下一关键字。
    if synthetic_mode {
        const KEYS: &[&str] = &[
            "DELIMITER", "DELIM", "SEP", "HEADER", "QUOTE", "ESCAPE", "COMPRESSION", "FORMAT",
        ];
        let up = block.to_ascii_uppercase();
        let mut starts: Vec<usize> = Vec::new();
        for kw in KEYS {
            let mut from = 0usize;
            while let Some(rel) = up[from..].find(kw) {
                let at = from + rel;
                let boundary_before =
                    at == 0 || matches!(up.as_bytes()[at - 1], b' ' | b',');
                let after = at + kw.len();
                let boundary_after =
                    after >= up.len() || matches!(up.as_bytes()[after], b' ' | b',' | b'=');
                if boundary_before && boundary_after {
                    starts.push(at);
                }
                from = at + kw.len();
            }
        }
        starts.sort_unstable();
        starts.dedup();
        for (i, &st) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(block.len());
            let seg = block[st..end].trim().trim_end_matches(',').trim();
            if !seg.is_empty() {
                opts_raw.push(seg.to_string());
            }
        }
    } else {
        let mut cur = String::new();
        let mut sq = false;
        for c in block.chars() {
            if c == '\'' {
                sq = !sq;
                cur.push(c);
            } else if c == ',' && !sq {
                opts_raw.push(cur.trim().to_string());
                cur = String::new();
            } else {
                cur.push(c);
            }
        }
        if !cur.trim().is_empty() {
            opts_raw.push(cur.trim().to_string());
        }
    }
    // 选项映射 → DF OPTIONS 键值
    let mut stored_as: Option<String> = None;
    let mut df_opts: Vec<(String, String)> = Vec::new();
    let mut header_seen = false;
    for opt in &opts_raw {
        // 形态 KEY value / KEY = value / KEY=value
        let norm = opt.trim_start_matches('=').trim().to_string();
        let (key, val) = match norm.split_once(|c: char| c == ' ' || c == '=') {
            Some((k, v)) => (k.trim().to_ascii_uppercase(), v.trim().trim_matches('\'').to_string()),
            None => (norm.to_ascii_uppercase(), String::new()),
        };
        match key.as_str() {
            "FORMAT" => stored_as = Some(val.to_ascii_uppercase()),
            "HEADER" => {
                // DuckDB HEADER 0 = 无表头；DF 'format.has_header' 布尔字符串。
                // （2026-09-13 实锤 DuckDB COPY TO 默认写 header——无 HEADER 选项
                // 的期望值首行是列名，见 write_header_default.test）
                header_seen = true;
                let has = val.trim() != "0";
                df_opts.push(("format.has_header".into(), has.to_string()));
            }
            "DELIMITER" | "DELIM" | "SEP" => {
                // 转义序列还原（write_header_default 实锤）：DuckDB `DELIMITER
                // '\t'` 的值是反斜杠+t 两字符，DF parse_value_options 按 u8 解析
                // 失败——转写时还原为真实控制字符。
                let v = val
                    .replace("\\t", "\t")
                    .replace("\\n", "\n")
                    .replace("\\r", "\r");
                df_opts.push(("format.delimiter".into(), v));
            }
            "QUOTE" => {
                df_opts.push(("format.quote".into(), val));
            }
            "ESCAPE" => {
                df_opts.push(("format.escape".into(), val));
            }
                "COMPRESSION" => {
                df_opts.push(("format.compression".into(), val.to_ascii_lowercase()));
            }
            "PARTITION_BY" | "PARTITION" => {
                // DF 原生支持 PARTITION BY，不映射到 OPTIONS，直接保留在输出中
                // 这里不做处理，让 DF 原生解析
            }
            // 无 DF 映射的 DuckDB 专有选项：宽容丢弃
            _ => {}
        }
    }
    // WITH (选项) 无 FORMAT 的形态（write_header_default 实锤）：DF 对 `WITH (`
    // 报 ParserError（Expected HEADER）——必须重写掉 WITH 块。无 FORMAT 信息时
    // 按扩展名推断（.csv/.tsv → CSV 等），推断不出保守放弃。
    let format = match stored_as {
        Some(f) => f,
        None => {
            // 路径切片剥掉尾部闭引号（after_path 指向闭引号之后）——带引号切片
            // 使 ends_with 全 false，WITH 形态的扩展名推断整体失效（tsv 实锤）
            let path_lower = sql[path_start..after_path - 1].to_ascii_lowercase();
            if path_lower.ends_with(".csv") || path_lower.ends_with(".tsv") {
                "CSV".to_string()
            } else if path_lower.ends_with(".parquet") || path_lower.ends_with(".pq") {
                "PARQUET".to_string()
            } else if path_lower.ends_with(".json") || path_lower.ends_with(".ndjson") {
                "JSON".to_string()
            } else if path_lower.ends_with(".arrow") || path_lower.ends_with(".feather") {
                "ARROW".to_string()
            } else {
                return sql.to_string()
            }
        }
    };
    let source = &sql[..to_pos];
    let path = &sql[path_start - 1..after_path]; // 含引号
    let mut out = format!("{source} TO {path} STORED AS {format}");
    // DuckDB COPY TO CSV 默认写 header（write_header_default 实锤：无 HEADER
    // 选项时期望文件首行是列名）——DF 写端默认无 header，显式补 true。
    if format == "CSV" && !header_seen && !df_opts.iter().any(|(k, _)| k == "format.has_header")
    {
        df_opts.push(("format.has_header".into(), "true".into()));
    }
    if !df_opts.is_empty() {
        let opts: Vec<String> = df_opts
            .iter()
            .map(|(k, v)| format!("'{k}' '{v}'"))
            .collect();
        out.push_str(&format!(" OPTIONS ({})", opts.join(", ")));
    }
    out
}
