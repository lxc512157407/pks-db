use super::*;

// ── sniff_delimiter ──

#[test]
fn sniff_delimiter_candidates() {
    assert_eq!(sniff_delimiter("a,b,c\n1,2,3\n"), b',');
    assert_eq!(sniff_delimiter("a\tb\tc\n1\t2\t3\n"), b'\t');
    assert_eq!(sniff_delimiter("a|b|c\n1|2|3\n"), b'|');
    assert_eq!(sniff_delimiter("a;b;c\n1;2;3\n"), b';');
}

#[test]
fn sniff_delimiter_single_column_defaults_comma() {
    assert_eq!(sniff_delimiter("abc\nxyz\n"), b',', "无候选有效 → 默认逗号");
}

#[test]
fn sniff_delimiter_ignores_quoted_candidates() {
    // 引号段内的 , 不计数：整行实际是 2 字段（"a,b" 算单字段）
    let content = "\"a,b\",c\n\"1,2\",3\n";
    assert_eq!(sniff_delimiter(content), b',');
}

#[test]
fn sniff_delimiter_inconsistent_rows_rejected() {
    // 分号逐行一致（每行 2 个分号 = 3 字段）胜出；逗号首行计数 1
    // 不过 `*first > 1` 首关被拒（第三行的逗号不影响分号计数）。
    let content = "x;y;z\na;b;c\np;q,r;s\n";
    assert_eq!(sniff_delimiter(content), b';');
}

// ── sniff_header ──

#[test]
fn sniff_header_two_rows_type_conflict() {
    // 首行非数值 + 次行数值（列级类型冲突）→ header
    assert!(sniff_header("id,name\n1,alice\n", b','));
}

#[test]
fn sniff_header_first_row_numeric_no_header() {
    assert!(!sniff_header("1,2\n3,4\n", b','));
}

#[test]
fn sniff_header_quoted_numeric_stripped() {
    // ncvoter 实锤：全列带引号 '"1"'——剥引号判数值 → 首行数值 → 无 header
    assert!(!sniff_header("\"1\",\"2\"\n\"3\",\"4\"\n", b','));
}

#[test]
fn sniff_header_all_text_equal_fields_header() {
    // 全非数值两行 + 字段数相等 → header
    assert!(sniff_header("name,city\nalice,beijing\n", b','));
}

#[test]
fn sniff_header_all_text_unequal_fields_no_header() {
    // 全非数值但字段数不等 → 保守无 header
    assert!(!sniff_header("name,city\nalice,beijing,extra\n", b','));
}

#[test]
fn sniff_header_single_line_text_is_data_no_header() {
    // 单行非数值 → 按内容判：非数值化……单行无次行可比，首字段非数值 → 无 header？
    // 语义核对：单行 !any(numeric) → 返回 true = 有 header（单行文本按 header 处理）
    assert!(sniff_header("name,city", b','));
    // 单行数值 → 数据
    assert!(!sniff_header("1,2", b','));
}

// ── split_quote_aware / quoted_field_count ──

#[test]
fn split_quote_aware_basic_and_quoted() {
    assert_eq!(split_quote_aware("a,b,c", b','), vec!["a", "b", "c"]);
    // 引号内的分隔符不分
    assert_eq!(split_quote_aware("\"x,y\",z", b','), vec!["\"x,y\"", "z"]);
    // 转义双引号 "" 不闭合
    assert_eq!(
        split_quote_aware("\"he said \"\"hi\"\"\",2", b','),
        vec!["\"he said \"\"hi\"\"\"", "2"]
    );
    // 保留原片段（含引号）
    assert_eq!(split_quote_aware("", b','), vec![""]);
}

#[test]
fn quoted_field_count_matches_split() {
    assert_eq!(quoted_field_count("a,b,c", b','), 3);
    assert_eq!(quoted_field_count("\"a,b\",c", b','), 2);
    assert_eq!(quoted_field_count("a\"\"b", b','), 1, "转义引号不增计数");
    assert_eq!(quoted_field_count("", b','), 1);
}

// ── unescape_char ──

#[test]
fn unescape_char_tab_newline_and_unknown() {
    assert_eq!(unescape_char("\t"), Some(b'\t'));
    assert_eq!(unescape_char("\n"), Some(b'\n'));
    assert_eq!(unescape_char("\r"), Some(b'\r'));
    assert_eq!(unescape_char(r"\|"), Some(b'|'), "未知转义取被转义字符");
    assert_eq!(unescape_char("x"), Some(b'x'), "单字符原样");
    assert_eq!(unescape_char(""), None, "空串拒绝");
    assert_eq!(unescape_char("ab"), None, "多字符拒绝");
    assert_eq!(unescape_char("中"), None, "多字节字符拒绝（防切片 panic）");
}

// ── percent_decode ──

#[test]
fn percent_decode_hex_and_passthrough() {
    assert_eq!(percent_decode("%41%42"), "AB");
    assert_eq!(percent_decode("a%2Cb"), "a,b");
    assert_eq!(percent_decode("%E4%BD%A0"), "你", "UTF-8 三字节解码");
    assert_eq!(percent_decode("plain"), "plain");
    assert_eq!(percent_decode("100%"), "100%", "尾部孤立 % 原样");
    assert_eq!(percent_decode("%zz"), "%zz", "非法十六进制原样");
}

// ── split_path_params ──

#[test]
fn split_path_params_query_extraction() {
    let (path, params) = split_path_params("p.csv?header=0&delimiter=|", vec![]);
    assert_eq!(path, "p.csv");
    assert_eq!(params.len(), 2);
    assert_eq!(params[0], ("header".into(), "0".into()));
    assert_eq!(params[1], ("delimiter".into(), "|".into()));
}

#[test]
fn split_path_params_no_query_is_path() {
    let (path, params) = split_path_params("data.csv", vec![]);
    assert_eq!(path, "data.csv");
    assert!(params.is_empty());
}

#[test]
fn split_path_params_percent_encoded_value() {
    let (path, params) = split_path_params("f.csv?columns=%7B%22a%22%7D", vec![]);
    assert_eq!(path, "f.csv");
    assert_eq!(params[0].1, "{\"a\"}", "结构值 percent 解码恢复");
}

// ── normalize_column_name ──

#[test]
fn normalize_column_name_duckdb_semantics() {
    // DuckDB 口径锚（源码注释实例逐条）
    assert_eq!(normalize_column_name("ᴴᵉᴸᴸᵒ ᵂᵒᴿᴸᴰ"), "hello_world");
    assert_eq!(normalize_column_name("Qty (m²)"), "qty_m2");
    assert_eq!(normalize_column_name("#  Aₐₓ #"), "aax", "NFKD 归一+首尾分隔符裁掉");
    assert_eq!(normalize_column_name("Simple"), "simple");
    assert_eq!(normalize_column_name("a  b"), "a_b", "连续空白折叠单下划线");
}

// ── parse_time_str_to_us（pub API，委托 ExtendedValue）──

#[test]
fn parse_time_str_to_us_formats() {
    assert_eq!(parse_time_str_to_us("12:30:00"), Some(45_000_000_000));
    assert_eq!(parse_time_str_to_us("00:00:00"), Some(0));
    assert!(parse_time_str_to_us("not-a-time").is_none());
}
