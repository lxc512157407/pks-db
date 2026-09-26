//! read_csv 词法/归一化层（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! 引号感知切分/计数、逻辑行、引号内换行折叠、多字节分隔符哨兵、主流行
//! 剥离、引号可信度检测、glob 展开、文件读取（gzip 解压）与小数分隔符重写。

use datafusion::common::Result;
use std::sync::Arc;
pub(super) fn read_csv_file(path: &str) -> Result<String> {
    let raw = std::fs::read(path).map_err(|e| {
        datafusion::common::DataFusionError::Execution(format!(
            "read_csv: cannot read {path}: {e}"
        ))
    })?;
    // gzip 魔数 1f 8b → 解压（compression_flag 语料实锤：.gz 文件 COPY FROM
    // 导入 0 行；DuckDB 按扩展名/COMPRESSION 选项自动解压）
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        use std::io::Read;
        let mut decoder = flate2::read::GzDecoder::new(&raw[..]);
        let mut s = String::new();
        decoder.read_to_string(&mut s).map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: gzip decompress failed for {path}: {e}"
            ))
        })?;
        return Ok(s);
    }
    String::from_utf8(raw).map_err(|e| {
        datafusion::common::DataFusionError::Execution(format!(
            "read_csv: not valid utf-8: {path}: {e}"
        ))
    })
}

/// glob 展开（简化版）：取模式中最后一个 `/` 前**不含通配符**的目录前缀，
/// 列目录后对文件名做 `*`/`?` 通配匹配；目录部分含通配不支持（原样返回，
/// 由后续 open 报错）。语料形态 `{TEST_DIR}/f*.csv` 单层目录足够。
pub(super) fn expand_glob(pattern: &str) -> Vec<String> {
    let (dir, file_pat) = match pattern.rsplit_once('/') {
        Some((d, f)) => (d.to_string(), f.to_string()),
        None => (String::from("."), pattern.to_string()),
    };
    if dir.contains('*') || dir.contains('?') {
        return vec![pattern.to_string()];
    }
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.path().is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if glob_match(&file_pat, &name) {
                out.push(format!("{dir}/{name}"));
            }
        }
    }
    out
}

/// 简易 glob 匹配：`*` 任意串、`?` 单字符（经典回溯；文件名短，无性能问题）。
pub(super) fn glob_match(pat: &str, s: &str) -> bool {
    fn rec(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len()).any(|i| rec(&p[1..], &t[i..])),
            Some('?') => !t.is_empty() && rec(&p[1..], &t[1..]),
            Some(c) => !t.is_empty() && t[0] == *c && rec(&p[1..], &t[1..]),
        }
    }
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = s.chars().collect();
    rec(&p, &t)
}

/// 欧洲小数分隔符重写：`\d+[sep]\d+`（且无空格/字母夹杂）→ `.` 形态。
/// 字面量外不感知（重写发生在整文件文本层，非数值文本含该 pattern 的
/// 场景（如 `a,b` 两个短字段）需列数一致性保护——只重写与主流列数一致
/// 行中**单字段整体匹配** \d+[sep]\d+ 的字段）。
pub(super) fn rewrite_decimal_separator(
    content: &str,
    delimiter: u8,
    quote: u8,
    sep: char,
) -> String {
    if sep == '.' {
        return content.to_string();
    }
    let lines = logical_lines(content, delimiter, quote);
    let counts: Vec<usize> = lines.iter().map(|l| quoted_field_count(l, delimiter)).collect();
    let mut freq: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for &c in &counts {
        *freq.entry(c).or_insert(0) += 1;
    }
    let dominant = freq.iter().max_by_key(|(k, v)| (**v, std::cmp::Reverse(**k))).map(|(k, _)| *k).unwrap_or(0);
    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    for (li, line) in lines.iter().enumerate() {
        if counts.get(li).copied().unwrap_or(0) != dominant {
            out_lines.push(line.clone());
            continue;
        }
        let fields = split_quote_aware(line, delimiter);
        let rewritten: Vec<String> = fields
            .iter()
            .map(|f| {
                let f = f.trim();
                // 单字段整体 \d+[sep]\d+（两侧无引号包裹才重写——保守）
                let looks_numeric = !f.is_empty()
                    && f.chars().next().map(|c| c.is_ascii_digit() || c == '-').unwrap_or(false)
                    && f.contains(sep)
                    && f.chars().all(|c| c.is_ascii_digit() || c == sep || c == '-');
                if looks_numeric {
                    f.replacen(sep, ".", 1)
                } else {
                    (*f).to_string()
                }
            })
            .collect();
        out_lines.push(rewritten.join(&(delimiter as char).to_string()));
    }
    let mut out = out_lines.join("\n");
    if content.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// no-quote 解析的 quote 占位字节（BEL 控制字符，文本数据中不会出现）。
/// arrow ReaderBuilder 必须给一个 quote 字节，无"关闭 quote"开关。
pub(super) const NO_QUOTE_BYTE: u8 = 0x07;

/// 引号内换行折叠占位符（BEL+1，与 NO_QUOTE_BYTE 同族的不可打印控制字符）。
pub(super) const NEWLINE_PLACEHOLDER: char = '\u{2}';

/// 折叠引号内换行：引号可信文件中，多行字段的 `\n` 替换为占位符——
/// arrow csv reader 字节 chunk 解析跨 chunk 丢行（14177 实锤），折叠后
/// 每个记录单物理行，读出后 [`rebuild_batch_unfold_newlines`] 还原。
pub(super) fn fold_quoted_newlines(content: &str, delimiter: u8, quote: u8) -> String {
    let _ = delimiter;
    let q = quote as char;
    let mut out = String::with_capacity(content.len());
    let mut in_q = false;
    let mut chars = content.chars().peekable();
    while let Some(c) = chars.next() {
        if c == q {
            in_q = !in_q;
            out.push(c);
            if in_q && chars.peek() == Some(&q) {
                out.push(chars.next().unwrap());
            }
        } else if c == '\n' && in_q {
            out.push(NEWLINE_PLACEHOLDER);
        } else {
            out.push(c);
        }
    }
    out
}

/// 还原折叠：Utf8 列值中的占位符换回真实换行（数值列无占位符，零成本跳过）。
pub(super) fn rebuild_batch_unfold_newlines(
    b: datafusion::arrow::record_batch::RecordBatch,
) -> Result<datafusion::arrow::record_batch::RecordBatch> {
    let mut changed = false;
    use datafusion::arrow::array::Array;
    let mut cols: Vec<Arc<dyn datafusion::arrow::array::Array>> = Vec::with_capacity(b.num_columns());
    let schema_ref = b.schema();
    for (i, col) in b.columns().iter().enumerate() {
        let dt = schema_ref.field(i).data_type().clone();
        if matches!(dt, datafusion::arrow::datatypes::DataType::Utf8) {
            let arr = col
                .as_any()
                .downcast_ref::<datafusion::arrow::array::StringArray>()
                .expect("utf8 col");
            let vals: Vec<Option<String>> = (0..arr.len())
                .map(|r| {
                    if arr.is_null(r) {
                        None
                    } else {
                        Some(arr.value(r).replace(NEWLINE_PLACEHOLDER, "\n"))
                    }
                })
                .collect();
            cols.push(Arc::new(datafusion::arrow::array::StringArray::from(
                vals,
            )));
            changed = true;
        } else {
            cols.push(Arc::clone(col));
        }
    }
    if !changed {
        return Ok(b);
    }
    datafusion::arrow::record_batch::RecordBatch::try_new(b.schema(), cols)
        .map_err(|e| e.into())
}

/// 引号感知逻辑行切分：返回各行原始字节（含引号内换行的多行字段并为一行）。
pub(super) fn logical_lines(content: &str, delimiter: u8, quote: u8) -> Vec<String> {
    let d = delimiter as char;
    let q = quote as char;
    let _ = d;
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut chars = content.chars().peekable();
    // `""` 语义消歧（null_comparison 实锤）：字段起始的 `""` 是空引号字段
    // （42,"" 行——此前被当转义对，in_q 挂尾把后续行全吞成一个逻辑行）；
    // 只有 in_q **内部**的 `""` 才是转义对。
    while let Some(c) = chars.next() {
        if c == q {
            if in_q {
                if chars.peek() == Some(&q) {
                    // 内部转义对：两引号进字段（保持 in_q）
                    cur.push(c);
                    cur.push(chars.next().unwrap());
                } else {
                    // 闭引号
                    in_q = false;
                    cur.push(c);
                }
            } else {
                cur.push(c);
                if chars.peek() == Some(&q) {
                    // 空引号字段 ""：开+闭
                    cur.push(chars.next().unwrap());
                } else {
                    in_q = true;
                }
            }
        } else if c == '\n' && !in_q {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 引号感知字段切分（`"x,y"` 作为一个字段；`""` 转义还原）。
/// 字节级扫描：UTF-8 多字节序列的高位字节不会与 ASCII 引号/分隔符混淆。
/// 多字节分隔符哨兵字节（内容中 \/x01 视为已被归一化的 delim）
pub(super) const MULTI_DELIM_SENTINEL: u8 = 0x01;

/// 多字节 ASCII 分隔符归一化：非引号内出现的 `delim` 整段替换为
/// [`MULTI_DELIM_SENTINEL`]。引号内的 delim 保留原样（CSV 语义）。
/// 返回 None = 不可归一化（内容已含哨兵 / delim 空）。
pub(super) fn normalize_multibyte_delim(content: &str, delim: &str, quote: u8) -> Option<String> {
    if delim.is_empty() {
        return None;
    }
    let sentinel = MULTI_DELIM_SENTINEL;
    if content.as_bytes().contains(&sentinel) {
        return None; // 数据自带哨兵，替换会误切
    }
    let d = delim.as_bytes();
    let b = content.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    let mut in_q = false;
    while i < b.len() {
        let c = b[i];
        if c == quote {
            if in_q && b.get(i + 1) == Some(&quote) {
                out.push(c);
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            in_q = !in_q;
            out.push(c);
            i += 1;
            continue;
        }
        if !in_q && b.len() - i >= d.len() && &b[i..i + d.len()] == d {
            out.push(sentinel);
            i += d.len();
            continue;
        }
        out.push(c);
        i += 1;
    }
    // ASCII delim 替换不触碰多字节 utf8 序列（续字节 >= 0x80），安全
    String::from_utf8(out).ok()
}

pub(super) fn split_quote_aware(line: &str, delimiter: u8) -> Vec<&str> {
    let b = line.as_bytes();
    let mut fields: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut in_q = false;
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'"' {
            if in_q {
                if b.get(i + 1) == Some(&b'"') {
                    i += 2;
                    continue;
                }
                in_q = false;
            } else {
                in_q = true;
            }
        } else if b[i] == delimiter && !in_q {
            fields.push(&line[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    fields.push(&line[start..]);
    fields
}

/// 引号感知字段计数（split 的引号盲区：`"x,y"` 是 1 个字段不是 2）。
pub(super) fn quoted_field_count(line: &str, delimiter: u8) -> usize {
    let d = delimiter as char;
    let cs: Vec<char> = line.chars().collect();
    let mut n = 1usize;
    let mut in_q = false;
    let mut i = 0usize;
    while i < cs.len() {
        if cs[i] == '"' {
            if in_q {
                if cs.get(i + 1) == Some(&'"') {
                    i += 2;
                    continue;
                }
                in_q = false;
            } else {
                in_q = true;
            }
        } else if cs[i] == d && !in_q {
            n += 1;
        }
        i += 1;
    }
    n
}

/// 剥离与主流列数不符的逻辑行（DuckDB auto sniffer skip 行语义）。众数唯一
/// 且存在偏离行才剥离；全文件行数一致（合法 CSV）→ 原样返回零扰动。
pub(super) fn normalize_to_dominant_rows(content: &str, delimiter: u8, quote: u8) -> String {
    let lines = logical_lines(content, delimiter, quote);
    if lines.len() <= 1 {
        return content.to_string();
    }
    let counts: Vec<usize> = lines
        .iter()
        .map(|l| quoted_field_count(l, delimiter))
        .collect();
    // 众数
    let mut freq: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for &c in &counts {
        *freq.entry(c).or_insert(0) += 1;
    }
    let dominant = freq
        .iter()
        .max_by_key(|(k, v)| (**v, std::cmp::Reverse(**k)))
        .map(|(k, _)| *k)
        .unwrap_or(0);
    if counts.iter().all(|&c| c == dominant) {
        return content.to_string();
    }
    let kept: Vec<String> = lines
        .iter()
        .zip(counts.iter())
        .filter(|(_, c)| **c == dominant)
        .map(|(l, _)| l.clone())
        .collect();
    let mut out = kept.join("\n");
    // 保留原文件尾换行形态
    if content.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// 引号可信度检测：RFC4180 合法形态 = 引号仅出现在 (a) 字段首（开引号）
/// (b) 闭引号后紧跟字段尾（换行/EOF）或分隔符 (c) 字段内 `""` 转义对。
/// 出现"字段中间裸引号"（开引号前非字段首，或闭引号后跟普通字符）→ 引号
/// 不可信 → 调用方降级 no-quote 解析。裸引号文件为 DuckDB 宽容写出形态
///（test_auto_5250 wiki 转储实锤：严格解析跨行吞行丢 27 行）。
pub(super) fn has_untrustworthy_quotes(content: &str, delimiter: u8) -> bool {
    let d = delimiter as char;
    let cs: Vec<char> = content.chars().collect();
    let mut in_q = false;
    let mut i = 0usize;
    while i < cs.len() {
        let c = cs[i];
        if c == '"' {
            if in_q {
                // 字段内 `""` 转义对 → 合法，双跳
                if cs.get(i + 1) == Some(&'"') {
                    i += 2;
                    continue;
                }
                in_q = false;
                // 闭引号后必须：EOF / 换行 / 分隔符
                match cs.get(i + 1) {
                    None => {}
                    Some('\n') | Some('\r') => {}
                    Some(&x) if x == d => {}
                    Some(_) => return true,
                }
            } else {
                // 开引号必须字段首：行首 / 换行后 / 分隔符后
                let ok_start = match i.checked_sub(1).map(|p| cs[p]) {
                    None => true,
                    Some('\n') | Some('\r') => true,
                    Some(p) if p == d => true,
                    _ => false,
                };
                if !ok_start {
                    return true;
                }
                in_q = true;
            }
        }
        i += 1;
    }
    // 文件结束仍在引号内（未闭合）→ 也不可信
    in_q
}
