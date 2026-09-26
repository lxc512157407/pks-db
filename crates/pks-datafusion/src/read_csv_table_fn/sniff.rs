//! read_csv 嗅探与列名规范（自 read_csv_table_fn.rs 拆出，2026-09-26）：
//! header/delimiter 嗅探、normalize_names 规范化、header completion。

use super::lex::*;
/// DuckDB `normalize_names=TRUE` 列名规范化（normalize_names 语料实锤）：
/// - 去空白 + 空段折叠（`#  a ` → `a`）
/// - 非 [a-zA-Z0-9_] ASCII 字符删除；重音字符音译近似（á→a，Ô→o）；
///   非字母数字开头的列名（含保留字 select/insert/join、数字开头 0_a、
///   纯符号 ☀）前置 `_`
pub(super) fn normalize_column_name(name: &str) -> String {
    // NFKD 兼容分解（上标/下标/全角归一：Aₐₓ→Aax、ᴴᵉᴸᴸᵒ→HeLLo、²→2）后：
    // 词间空白/符号 → 下划线 + 全串小写（DuckDB 口径：`ᴴᵉᴸᴸᵒ ᵂᵒᴿᴸᵈ` →
    // hello_world、`Qty (m²)` → qty_m2、`#  Aₐₓ #` → aax——首尾分隔符裁掉）
    use unicode_normalization::UnicodeNormalization as _;
    let name: String = name.nfkd().collect();
    let mut words = String::with_capacity(name.len());
    let mut pending_sep = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            if pending_sep && !words.is_empty() && !words.ends_with('_') {
                words.push('_');
            }
            pending_sep = false;
            words.extend(c.to_lowercase());
        } else {
            pending_sep = true;
        }
    }
    let squashed: String = words.trim_matches('_').to_string();
    let mut out = String::with_capacity(squashed.len());
    for c in squashed.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if c == ' ' {
            // 已折叠的空格删除（"#  a " → "a"：split_whitespace 已去首尾/折叠）
        } else {
            // 重音/变音符近似音译（á→a, Ô→o；to_ascii_lowercase 只处理 ASCII
            // 字符原样返回——非 ASCII 需手工映射）。其余符号删除。
            let mapped = match c {
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => Some('a'),
                'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => Some('A'),
                'é' | 'è' | 'ê' | 'ë' => Some('e'),
                'É' | 'È' | 'Ê' | 'Ë' => Some('E'),
                'í' | 'ì' | 'î' | 'ï' => Some('i'),
                'Í' | 'Ì' | 'Î' | 'Ï' => Some('I'),
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' => Some('o'),
                'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => Some('O'),
                'ú' | 'ù' | 'û' | 'ü' => Some('u'),
                'Ú' | 'Ù' | 'Û' | 'Ü' => Some('U'),
                'ñ' => Some('n'),
                'Ñ' => Some('N'),
                'ç' => Some('c'),
                'Ç' => Some('C'),
                _ => None,
            };
            if let Some(m) = mapped {
                out.push(m);
            }
        }
    }
    if out.is_empty() {
        return "_".to_string();
    }
    // 保留字前置 _（DuckDB 规范化语义：保留字不作裸标识符）
    const RESERVED: &[&str] = &[
        "select", "insert", "update", "delete", "join", "from", "where", "group",
        "order", "having", "limit", "offset", "union", "all", "and", "or", "not",
        "null", "true", "false", "case", "when", "then", "else", "end", "as",
        "on", "in", "is", "like", "between", "values", "table", "create", "drop",
    ];
    let lower = out.to_ascii_lowercase();
    if RESERVED.contains(&lower.as_str()) {
        return format!("_{out}");
    }
    let first = out.chars().next().unwrap();
    if !first.is_ascii_alphabetic() && first != '_' {
        format!("_{out}")
    } else {
        out
    }
}

/// DuckDB header completion（2026-09-15，header_completion 语料实锤）：
/// 空列名补 `column{位置}`（按 zero_width 补零，missing_header_col /
/// missing_many_col 实锤）；重复列名 / 冲突名按"追加 `_1` 直到唯一"改名
///（`a,b,a,a_1` → `a, b, a_1, a_1_1`）。否则 DF 对重复 qualified field name
/// 直接 Schema error，CTAS 整链连坐。
pub(super) fn complete_header_names(
    schema: datafusion::arrow::datatypes::Schema,
    zero_width: usize,
) -> datafusion::arrow::datatypes::Schema {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let renamed: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let orig = f.name().clone();
            let mut cand = if orig.is_empty() {
                format!("column{:0w$}", i, w = zero_width)
            } else {
                orig.clone()
            };
            while used.contains(&cand) {
                cand.push_str("_1");
            }
            used.insert(cand.clone());
            f.as_ref().clone().with_name(cand)
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(renamed, schema.metadata().clone())
}

/// 首行嗅探：首行任一字段可解析为数值 → 无 header；全部非数值 → header。
/// 单行文件同规则判内容（single_value.csv 单行 `Test` 非数值 → header、
/// 数据 0 行；type_candidates 单行 `1|1.1|bla` 首字段数值 → 数据——两语料
/// 对拍实锤，单行不是无条件 header）。
pub(super) fn sniff_header(content: &str, delimiter: u8) -> bool {
    let d = delimiter as char;
    let mut lines = content.lines();
    let Some(l1) = lines.next() else {
        return false;
    };
    // 剥引号再判数值（ncvoter 实锤：全列带引号 '"1"'，不剥则首行全非数值
    // → 误判 header 吃掉首行；DuckDB 嗅探对引号值先剥后判）
    let numeric = |s: &str| s.trim().trim_matches('"').parse::<f64>().is_ok();
    match lines.next() {
        None => {
            // 单行：无次行可比 → 按内容判（首字段数值化 → 数据）
            !l1.split(d).any(numeric)
        }
        Some(l2) => {
            let f1 = split_quote_aware(l1, delimiter);
            let f2 = split_quote_aware(l2, delimiter);
            // 首行任一列数值化 → 无 header
            if f1.iter().any(|f| numeric(f)) {
                return false;
            }
            // 列级类型冲突（trailing comma / null_padding 语料实锤：header
            // `id,name,lat,lon` + 数据行多一列——字段数不等，但首行非数值
            // 列对应次行数值列 → 首行是 header）
            let n = f1.len().min(f2.len());
            if (0..n).any(|i| !numeric(f1[i]) && numeric(f2[i])) {
                return true;
            }
            // 全非数值两行：字段数相等 → header；不等保守无 header
            f1.len() == f2.len()
        }
    }
}

/// 分隔符嗅探（DuckDB read_csv(_auto) auto-detect 简化版，2026-09-15）。
///
/// 候选 `[',', '\t', '|', ';']`，对前 10 非空行统计各候选的切分一致性：
/// 某候选切出的字段数 >1 且逐行相等 → 有效分隔符，取字段数最大者；
/// 无候选有效 → 单列文件，默认 `','`。引号段内的候选字符不计数
///（`"a,b"` 算单字段）。千位分隔（thousands 选项）形态不支持——挂账。
pub(super) fn sniff_delimiter(content: &str) -> u8 {
    const CANDIDATES: [u8; 4] = [b',', b'\t', b'|', b';'];
    const MAX_LINES: usize = 10;
    let mut best = b',';
    let mut best_score = 1usize; // 单列基线
    for cand in CANDIDATES {
        let d = cand as char;
        let mut counts: Vec<usize> = Vec::new();
        for line in content.lines().filter(|l| !l.trim().is_empty()).take(MAX_LINES) {
            let mut n = 1usize;
            let mut in_quote = false;
            for c in line.chars() {
                if c == '"' {
                    in_quote = !in_quote;
                } else if c == d && !in_quote {
                    n += 1;
                }
            }
            counts.push(n);
        }
        let Some(first) = counts.first() else { continue };
        if *first > 1 && counts.iter().all(|&c| c == *first) && *first > best_score {
            best_score = *first;
            best = cand;
        }
    }
    best
}

pub(super) fn unescape_char(s: &str) -> Option<u8> {
    match s {
        "\\t" => Some(b'\t'),
        "\\n" => Some(b'\n'),
        "\\r" => Some(b'\r'),
        "" => None,
        // 未知转义 `\\x`（如 DuckDB `delim = '\\|'`）：取被转义字符本身
        //（many_bytes 语料：`\\|` = 字面管道）
        other if other.len() == 2 && other.starts_with('\\') => {
            other.as_bytes()[1].into()
        }
        other => {
            // arrow csv 的 delimiter/quote 均为单字节：多字节字符（unicode
            // 分隔符）截断首字节会误命中多字节字符内部字节 → 切片 panic
            //（copy/ 语料 unicode delimiter 实锤）→ 拒绝，落回嗅探/默认
            let c = other.chars().next()?;
            if other.chars().count() > 1 || c.len_utf8() != 1 {
                return None;
            }
            Some(c as u8)
        }
    }
}
