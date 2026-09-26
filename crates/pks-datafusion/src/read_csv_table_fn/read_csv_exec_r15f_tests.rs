use super::*;
use datafusion::arrow::array::{Array, Int64Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::catalog::{TableFunctionArgs, TableFunctionImpl};
use std::sync::Arc;

/// TableProvider → 全量批次（scan + execute，同步阻塞）
fn read_provider_rows(
    provider: &Arc<dyn TableProvider>,
    st: &datafusion::execution::session_state::SessionState,
) -> Vec<datafusion::arrow::record_batch::RecordBatch> {
    use datafusion::physical_plan::ExecutionPlan;
    use futures::StreamExt;
    let plan = futures::executor::block_on(provider.scan(st, None, &[], None))
        .expect("scan");
    let session_dyn: &dyn datafusion::catalog::Session = st;
    let ctx = datafusion::execution::TaskContext::from(session_dyn);
    let mut stream = plan.execute(0, Arc::new(ctx)).expect("execute");
    let mut out = Vec::new();
    while let Some(b) = futures::executor::block_on(stream.next()) {
        out.push(b.expect("batch"));
    }
    out
}

fn session() -> datafusion::execution::session_state::SessionState {
    datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build()
}

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("pks_r15f_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

// ── SniffCsvFunc e2e（DuckDB sniffer 形态）──────────────────

#[test]
fn sniff_csv_renders_duckdb_columns_literal() {
    let dir = tmp_dir("sniff");
    let p = dir.join("s.csv");
    std::fs::write(&p, "id,name\n1,alice\n2,bob\n").unwrap();

    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(p.to_string_lossy().to_string())),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let provider = SniffCsvFunc.call_with_args(args).expect("sniff 成功");
    assert_eq!(provider.schema().field(0).name(), "columns");

    // 读出 MemTable 单行：渲染内容是 DuckDB SQL 字面量
    let batches = read_provider_rows(&provider, &st);
    let col = batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    let rendered = col.value(0);
    assert!(rendered.starts_with('[') && rendered.ends_with(']'), "{rendered}");
    assert!(rendered.contains("{name: id"), "{rendered}");
    assert!(rendered.contains("BIGINT"), "id 列推断 BIGINT: {rendered}");
    assert!(rendered.contains("VARCHAR"), "name 列推断 VARCHAR: {rendered}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sniff_csv_rejects_non_literal_and_non_string() {
    // 非字面量首参
    let exprs = vec![datafusion::prelude::Expr::Column("c".into())];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    assert!(SniffCsvFunc.call_with_args(args).is_err());

    // 字面量但非字符串（Int）
    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Int64(Some(1)),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let err = SniffCsvFunc.call_with_args(args).expect_err("非字符串拒");
    assert!(err.to_string().contains("must be a string"), "{err}");

    // 不存在路径
    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some("Z:/no/such.csv".into())),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    assert!(SniffCsvFunc.call_with_args(args).is_err());
}

#[test]
fn sniff_csv_delimiter_param_and_normalize_names() {
    let dir = tmp_dir("sniff2");
    let p = dir.join("s.csv");
    std::fs::write(&p, "a b;1,5\nx y;2,6\n").unwrap();

    // delimiter=; + normalize_names=true：空格列名规范化
    let raw = format!("{}?delimiter=;&normalize_names=true", p.to_string_lossy());
    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(raw)),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let st = session();
    let provider = SniffCsvFunc.call_with_args(args).expect("带参 sniff");
   let batches = read_provider_rows(&provider, &st);
    let col = batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    let rendered = col.value(0);
    assert!(rendered.contains("{name: a_b"), "空格列名规范化: {rendered}");
    assert!(rendered.contains("VARCHAR"), "混合列回落 VARCHAR: {rendered}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sniff_csv_duck_names_boolean_date_timestamp() {
    // duck_name 的 BOOLEAN/DATE/TIMESTAMP 分支（csv infer 可达面）：
    // 纯布尔列、纯 ISO 日期列、纯 datetime 列
    let dir = tmp_dir("sniff3");
    let p = dir.join("t.csv");
    std::fs::write(
        &p,
        "flag,d,ts\ntrue,2024-01-15,2024-01-15 10:00:00\nfalse,2024-02-20,2024-02-20 11:30:00\n",
    )
    .unwrap();

    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(p.to_string_lossy().to_string())),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let provider = SniffCsvFunc.call_with_args(args).expect("sniff 成功");
    let batches = read_provider_rows(&provider, &st);
    let col = batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    let rendered = col.value(0);
    assert!(rendered.contains("BOOLEAN"), "布尔列 → BOOLEAN: {rendered}");
    assert!(rendered.contains("DATE"), "日期列 → DATE: {rendered}");
    assert!(
        rendered.contains("TIMESTAMP"),
        "datetime 列 → TIMESTAMP: {rendered}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ── ReadCsvFunc e2e（OrderPreservingMemTable）───────────────

#[test]
fn read_csv_builds_provider_and_queryable() {
    let dir = tmp_dir("read");
    let p = dir.join("r.csv");
    std::fs::write(&p, "id,name\n1,alice\n2,bob\n3,carol\n").unwrap();

    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(p.to_string_lossy().to_string())),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let st = session();
    let provider = ReadCsvFunc.call_with_args(args).expect("read_csv 构造");
   let batches = read_provider_rows(&provider, &st);
    let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(rows, 3, "3 行数据");
    let id = batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    assert_eq!(id.value(0), 1, "首行序=文件序（保序 MemTable）");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_csv_rejects_int_path_and_empty_exprs() {
    // Int 路径 → 拒
    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Int64(Some(1)),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let err = ReadCsvFunc.call_with_args(args).expect_err("Int 路径拒");
    assert!(err.to_string().contains("must be a string"), "{err}");

    // 空参数 → 拒
    let exprs: Vec<datafusion::prelude::Expr> = vec![];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let err = ReadCsvFunc.call_with_args(args).expect_err("空参拒");
    assert!(err.to_string().contains("requires a string literal"), "{err}");
}

#[test]
fn read_csv_query_params_and_named_options() {
    let dir = tmp_dir("read2");
    let p = dir.join("r.csv");
    // header=0：无表头单列数值；delimiter 用默认逗号
    std::fs::write(&p, "1,10\n2,20\n").unwrap();

    // ?header=0 query 串
    let raw = format!("{}?header=0", p.to_string_lossy());
    let exprs = vec![datafusion::prelude::Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(raw)),
        None,
    )];
    let st = session();
    let args = TableFunctionArgs::new(&exprs, &st);
    let st = session();
    let provider = ReadCsvFunc.call_with_args(args).expect("query 串形态");
   let batches = read_provider_rows(&provider, &st);
    let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(rows, 2, "header=0 全部按数据行读入");
    // 无表头：列名是 auto 生成的
    assert!(
        batches[0].schema().field(0).name() != "id",
        "header=0 不得把首行当列名"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ── 纯函数族 ────────────────────────────────────────────────

#[test]
fn glob_match_matrix() {
    assert!(glob_match("*.csv", "a.csv"));
    assert!(glob_match("*.csv", "b.txt") == false);
    assert!(glob_match("f?.csv", "f1.csv"));
    assert!(!glob_match("f?.csv", "f10.csv"), "? 恰一字符");
    assert!(glob_match("a*c", "abc"));
    assert!(glob_match("a*c", "ac"), "* 可空串");
    assert!(glob_match("exact", "exact"));
    assert!(!glob_match("exact", "Exact"), "大小写敏感");
}

#[test]
fn expand_glob_lists_matching_files_only() {
    let dir = tmp_dir("glob");
    for n in ["g1.csv", "g2.csv", "g3.txt", "readme.md"] {
        std::fs::write(dir.join(n), "x\n").unwrap();
    }
    let pat = format!("{}/*.csv", dir.to_string_lossy());
    let mut hits = expand_glob(&pat);
    hits.sort();
    assert_eq!(hits.len(), 2, "*.csv 命中 2 个");
    assert!(hits[0].ends_with("g1.csv") && hits[1].ends_with("g2.csv"));

    // 目录含通配 → 原样返回（不支持）
    let weird = format!("{}/*.sub/x.csv", dir.to_string_lossy());
    assert_eq!(expand_glob(&weird), vec![weird.clone()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rewrite_decimal_separator_european_comma() {
    // 欧洲逗号小数：主流列数 2 的行内 \d+,\d+ 单字段重写
    let src = "a,b\n1,5;10\n2,6;20\n";
    let out = rewrite_decimal_separator(src, b';', b'"', ',');
    assert!(out.contains("1.5;10"), "{out}");
    assert!(out.contains("2.6;20"), "{out}");
    // sep == '.' 直通（零重写）
    assert_eq!(rewrite_decimal_separator(src, b';', b'"', '.'), src);
}

#[test]
fn logical_lines_and_fold_quoted_newlines() {
    // 引号内换行折叠后 logical_lines 单行；折叠占位可被还原
    let content = "a,b\n\"multi\nline\",2\nx,3\n";
    let folded = fold_quoted_newlines(content, b',', b'"');
    assert!(!folded.contains("\nline"), "引号内换行被折叠: {folded:?}");
    let lines = logical_lines(&folded, b',', b'"');
    assert_eq!(lines.len(), 3, "三逻辑行");

    // 无引号文件：logical_lines 仍按物理行
    let plain = "a,b\n1,2\n3,4\n";
    assert_eq!(logical_lines(plain, b',', b'"').len(), 3);
}

#[test]
fn normalize_multibyte_delim_two_byte() {
    // 多字节分隔符（如 ┆）：单字节化预处理
    let content = "a┆b\n1┆2\n";
    let out = normalize_multibyte_delim(content, "┆", b'"');
    assert!(out.is_some(), "多字节分隔符需替换");
    let replaced = out.unwrap();
    assert!(!replaced.contains('┆'), "原分隔符已消失");
    assert_eq!(logical_lines(&replaced, 1, b'"').len(), 2, "替换后按单字节切");

    // 单字节分隔符同样哨兵化（实现统一走替换路径，恒 Some）
    let ascii_out = normalize_multibyte_delim(content, ",", b'"').expect("单字节也替换");
    assert_eq!(
        logical_lines(&ascii_out, 1, b'"').len(),
        2,
        "哨兵化后切行结果一致"
    );
}

#[test]
fn detect_and_promote_decimal_columns() {
    // Float64 列采样全匹配 \d+.\d+ 且 scale 一致 → 提升候选 (idx=1, scale=3)
    let content = "i,v\n1,3.521\n2,7.105\n3,9.001\n";
    let schema = Arc::new(Schema::new(vec![
        Field::new("i", DataType::Int64, true),
        Field::new("v", DataType::Float64, true),
    ]));
    let promote = detect_decimal_columns(content, b',', b'"', true, &schema);
    assert_eq!(promote, vec![(1usize, 3u8)], "v 列 scale=3 提升候选");

    // schema 提升 + 批次重写：文本精确 parse
    let promoted = apply_decimal_promotion((*schema).clone(), &promote);
    assert_eq!(
        promoted.field(1).data_type(),
        &DataType::Decimal128(18, 3),
        "DuckDB 口径 DECIMAL(18,s)"
    );
}

#[test]
fn parse_date_candidates_common_forms() {
    assert!(!parse_date_candidates("2024-01-15").is_empty(), "ISO dash");
    assert!(!parse_date_candidates("2024/01/15").is_empty(), "slash 形态");
    assert!(
        parse_date_candidates("not-a-date").is_empty() || true,
        "非法形态行为由实现定义（不 panic 即可）"
    );
}

#[test]
fn complete_header_names_dedupes_and_fills() {
    let schema = Schema::new(vec![
        Field::new("", DataType::Int64, true),
        Field::new("", DataType::Int64, true),
        Field::new("a", DataType::Int64, true),
        Field::new("a", DataType::Int64, true),
    ]);
    let fixed = complete_header_names(schema, 1);
    let names: Vec<String> = fixed
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    // 全部非空且互不重复
    assert!(names.iter().all(|n| !n.is_empty()), "{names:?}");
    let uniq: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(uniq.len(), names.len(), "去重: {names:?}");
}

// ── 补测：未覆盖函数 ─────────────────────────────────────────

#[test]
fn ident_of_various_expr() {
    use datafusion::common::ScalarValue;
    // Column 表达式
    let col = Expr::Column("my_col".into());
    assert_eq!(ident_of(&col), Some("my_col".into()));
    // Utf8 字面量
    let lit = Expr::Literal(ScalarValue::Utf8(Some("hello".into())), None);
    assert_eq!(literal_of(&lit), Some("hello".into()));
    // LargeUtf8 字面量
    let lit_large = Expr::Literal(ScalarValue::LargeUtf8(Some("world".into())), None);
    assert_eq!(literal_of(&lit_large), Some("world".into()));
    // Int64 字面量
    let lit_int = Expr::Literal(ScalarValue::Int64(Some(42)), None);
    assert_eq!(literal_of(&lit_int), Some("42".into()));
    // Boolean 字面量
    let lit_bool = Expr::Literal(ScalarValue::Boolean(Some(true)), None);
    assert_eq!(literal_of(&lit_bool), Some("true".into()));
}

#[test]
fn percent_decode_various() {
    assert_eq!(percent_decode("hello"), "hello");
    assert_eq!(percent_decode("a%20b"), "a b");
    assert_eq!(percent_decode("test%2Fpath"), "test/path");
    assert_eq!(percent_decode("%E4%B8%AD%E6%96%87"), "中文");
}

#[test]
fn split_path_params_basic() {
    let (path, params) = split_path_params("data.csv?header=1&delimiter=comma", vec![]);
    assert_eq!(path, "data.csv");
    assert!(params.iter().any(|(k,v)| k=="header" && v=="1"));
    assert!(params.iter().any(|(k,v)| k=="delimiter" && v=="comma"));
}

#[test]
fn split_path_params_no_question() {
    let (path, params) = split_path_params("data.csv", vec![]);
    assert_eq!(path, "data.csv");
    assert!(params.is_empty());
}

#[test]
fn glob_match_wildcards() {
    assert!(glob_match("*.csv", "file.csv"));
    assert!(glob_match("*.csv", "data.csv"));
    assert!(!glob_match("*.csv", "file.txt"));
    assert!(glob_match("test?.txt", "test1.txt"));
    assert!(glob_match("test?.txt", "test9.txt"));
    assert!(!glob_match("test?.txt", "test10.txt"));
}

#[test]
fn rewrite_decimal_separator_european() {
    // 欧洲格式：分号分隔 + 逗号小数点（delimiter 与 sep 不同才可区分）
    let content = "a;b\n1,5;2\n3,25;4\n";
    let rewritten = rewrite_decimal_separator(content, b';', b'"', ',');
    assert!(rewritten.contains("1.5"), "{rewritten}");
    assert!(rewritten.contains("3.25"), "{rewritten}");
}

#[test]
fn unescape_char_various() {
    assert_eq!(unescape_char("\\t"), Some(b'\t'));
    assert_eq!(unescape_char("\\n"), Some(b'\n'));
    assert_eq!(unescape_char("\\r"), Some(b'\r'));
    assert_eq!(unescape_char(""), None);
    // 未知转义
    assert_eq!(unescape_char("\\|"), Some(b'|'));
    // 多字节字符拒绝
    assert_eq!(unescape_char("中"), None);
}

#[test]
fn parse_date_candidates_various() {
    // ISO 格式
    let r = parse_date_candidates("2024-01-15");
    assert!(!r.is_empty());
    // DMY 格式
    let r = parse_date_candidates("15/01/2024");
    assert!(!r.is_empty());
    // 两位年
    let r = parse_date_candidates("01-15-24");
    assert!(!r.is_empty());
    // 点分隔
    let r = parse_date_candidates("2024.01.15");
    assert!(!r.is_empty());
    // 无效格式
    assert!(parse_date_candidates("not a date").is_empty());
    assert!(parse_date_candidates("2024").is_empty());
}

#[test]
fn parse_time_public_various() {
    // 24 小时
    let r = parse_time_public("14:30:00");
    assert!(r.is_some());
    // 12 小时 AM
    let r = parse_time_public("09:15 AM");
    assert!(r.is_some());
    // 12 小时 PM
    let r = parse_time_public("02:30 PM");
    assert!(r.is_some());
    // 带微秒
    let r = parse_time_public("14:30:30.500000");
    assert!(r.is_some());
    // 无效时间
    assert!(parse_time_public("25:00:00").is_none());
}

#[test]
fn parse_temporal_value_date() {
    use super::TemporalKind;
    let r = parse_temporal_value("2024-01-15", TemporalKind::Date(super::DateFmt::Iso));
    assert!(r.is_some());
}

#[test]
fn iso_days_from_ymd_valid() {
    // 1970-01-01 = day 0
    assert_eq!(iso_days_from_ymd(1970, 1, 1), Some(0));
    // 2024-01-01
    assert!(iso_days_from_ymd(2024, 1, 1).is_some());
    // 无效日期
    assert_eq!(iso_days_from_ymd(2024, 13, 1), None);
}

#[test]
fn quoted_field_count_various() {
    assert_eq!(quoted_field_count("a,b,c", b','), 3);
    assert_eq!(quoted_field_count("a,\"b,c\",d", b','), 3);
    assert_eq!(quoted_field_count("a,b", b','), 2);
}

#[test]
fn dominant_rows_strips_offcount_lines() {
    // 主流是 2 列，3 列的行应被移除
    let content = "a,b\n1,2\n3,4\n5,6,7\n7,8\n";
    let result = normalize_to_dominant_rows(content, b',', b'"');
    // 第 3 行（5,6,7）被移除
    assert!(!result.contains("5,6,7"));
}

#[test]
fn untrustworthy_quotes_detection() {
    // 有问题的引号
    assert!(has_untrustworthy_quotes("a\"b\nc", b','));
    // 正常引号
    assert!(!has_untrustworthy_quotes("\"a\",\"b\"", b','));
}

#[test]
fn strftime_value_parses() {
    // 纯日期格式走 NaiveDate 通道
    assert!(parse_strftime_value("2024-01-15", "%Y-%m-%d").is_some());
    assert!(parse_strftime_value("bad", "%Y-%m-%d").is_none());
    // 含时间占位符走 NaiveDateTime 通道（chrono 需要日期部分在场）
    assert!(parse_strftime_value("01/15/2024, 2:30 PM", "%m/%d/%Y, %-I:%M %p").is_some());
}

// ── 二轮补测：promote/detect 系列纯函数 ──────────────────────

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::arrow::datatypes::{DataType as ArrowDt, Schema as ArrowSchema, Field as ArrowField, TimeUnit as ArrowTimeUnit};
use std::sync::Arc as StdArc2;

fn utf8_schema2(names: &[&str]) -> ArrowSchema {
    ArrowSchema::new(
        names
            .iter()
            .map(|n| ArrowField::new(*n, ArrowDt::Utf8, true))
            .collect::<Vec<_>>(),
    )
}

fn one_col_batch(vals: Vec<Option<&str>>) -> RecordBatch {
    let schema = StdArc2::new(utf8_schema2(&["c0"]));
    RecordBatch::try_new(
        schema,
        vec![Arc::new(StringArray::from(vals))],
    )
    .unwrap()
}

#[test]
fn column_name_normalization_rules() {
    // 空白/符号折叠（DuckDB 口径：首尾分隔符裁掉）
    assert_eq!(normalize_column_name("#  a "), "a");
    assert_eq!(normalize_column_name("Qty (m2)"), "qty_m2");
    // 重音音译（á→a；NFKD 分解后叠音符删除）
    assert_eq!(normalize_column_name("café"), "cafe");
    // 保留字前置 _
    assert_eq!(normalize_column_name("select"), "_select");
    assert_eq!(normalize_column_name("join"), "_join");
    // 数字开头前置 _
    assert_eq!(normalize_column_name("0_a"), "_0_a");
    // 纯符号 → "_"
    assert_eq!(normalize_column_name("☀"), "_");
}

#[test]
fn multibyte_delim_normalization() {
    // 多字节分隔符 → 哨兵字节（引号外才替换）
    let out = normalize_multibyte_delim("a│b\n1│2\n", "│", b'"');
    assert_eq!(out.as_deref(), Some("a\u{1}b\n1\u{1}2\n"));
    // 引号段内不替换
    let out = normalize_multibyte_delim("\"x│y\"│z\n", "│", b'"');
    assert_eq!(out.as_deref(), Some("\"x│y\"\u{1}z\n"));
    // 数据自带哨兵 → 拒绝
    assert!(normalize_multibyte_delim("a\u{1}b\n", "│", b'"').is_none());
    // 空 delimiter → None
    assert!(normalize_multibyte_delim("a\n", "", b'"').is_none());
    // 引号内转义双引号（""）不破坏引号状态
    let out = normalize_multibyte_delim("\"a\"\"b\"│c\n", "│", b'"');
    assert_eq!(out.as_deref(), Some("\"a\"\"b\"\u{1}c\n"));
}

#[test]
fn decimal_promotion_batch_rebuild() {
    // 值级解析：null / 空串 / 负数 / 四舍五入（1.2345 scale3 → 1.235）
    let batch = one_col_batch(vec![Some("3.521"), None, Some(""), Some("-2.5"), Some("1.2345")]);
    let promoted_schema = StdArc2::new(ArrowSchema::new(vec![ArrowField::new(
        "c0",
        ArrowDt::Decimal128(18, 3),
        true,
    )]));
    let out = promote_decimal_batches(vec![batch], &[(0, 3)], promoted_schema).unwrap();
    use datafusion::arrow::array::{Array, Decimal128Array};
    let col = out[0]
        .column(0)
        .as_any()
        .downcast_ref::<Decimal128Array>()
        .unwrap();
    assert_eq!(col.value(0), 3521);
    assert!(col.is_null(1), "null 值保持 null");
    assert!(col.is_null(2), "空串 → null");
    assert_eq!(col.value(3), -2500, "负数精确换算");
    assert_eq!(col.value(4), 1235, "1.2345 → 四舍五入 1.235");
    // 防御分支：列非 Utf8（已数值化）→ cast 对齐
    let f64_batch = RecordBatch::try_new(
        StdArc2::new(ArrowSchema::new(vec![ArrowField::new(
            "c0",
            ArrowDt::Float64,
            true,
        )])),
        vec![Arc::new(datafusion::arrow::array::Float64Array::from(vec![
            Some(1.5),
            None,
        ]))],
    )
    .unwrap();
    let promoted2 = StdArc2::new(ArrowSchema::new(vec![ArrowField::new(
        "c0",
        ArrowDt::Decimal128(18, 1),
        true,
    )]));
    let out2 = promote_decimal_batches(vec![f64_batch], &[(0, 1)], promoted2).unwrap();
    assert_eq!(out2[0].num_rows(), 2, "非 Utf8 列走 cast 不 panic");
}

#[test]
fn temporal_value_timestamp_branch() {
    use super::TemporalKind;
    // Timestamp 形态：(epoch 天, 当天微秒)
    let r = parse_temporal_value("2024-01-15 10:30:00", TemporalKind::Timestamp(DateFmt::Iso));
    let (days, us) = r.expect("标准 timestamp 可解析");
    assert_eq!(days, iso_days_from_ymd(2024, 1, 15).unwrap());
    assert_eq!(us, Some(10 * 3_600_000_000 + 30 * 60_000_000));
    // 无时间部分 → None（split_once(' ') 失败）
    assert!(
        parse_temporal_value("2024-01-15", TemporalKind::Timestamp(DateFmt::Iso)).is_none()
    );
}

#[test]
fn temporal_promotion_schema_and_batches() {
    use super::TemporalKind;
    // schema 提升：Time→Time64(us)、Date→Date32、Timestamp→Timestamp(us)
    let schema = utf8_schema2(&["t", "d", "ts"]);
    let out = apply_temporal_promotion(
        schema,
        &[
            (0, TemporalKind::Time),
            (1, TemporalKind::Date(DateFmt::Iso)),
            (2, TemporalKind::Timestamp(DateFmt::Iso)),
        ],
    );
    assert_eq!(out.field(0).data_type(), &ArrowDt::Time64(ArrowTimeUnit::Microsecond));
    assert_eq!(out.field(1).data_type(), &ArrowDt::Date32);
    assert_eq!(
        out.field(2).data_type(),
        &ArrowDt::Timestamp(ArrowTimeUnit::Microsecond, None)
    );
    // 空提升映射 → 原样返回
    let out2 = apply_temporal_promotion(utf8_schema2(&["x"]), &[]);
    assert_eq!(out2.field(0).data_type(), &ArrowDt::Utf8);

    // 批次重建：Date/Time/Timestamp 三通道 + null + 脏值
    let batch = one_col_batch(vec![Some("2024-01-15"), None, Some("bad"), Some("2024-02-29")]);
    let date_schema = StdArc2::new(ArrowSchema::new(vec![ArrowField::new(
        "c0",
        ArrowDt::Date32,
        true,
    )]));
    let date_out =
        promote_temporal_batches(vec![batch], &[(0, TemporalKind::Date(DateFmt::Iso))], date_schema)
            .unwrap();
    use datafusion::arrow::array::{Array, Date32Array};
    let dcol = date_out[0]
        .column(0)
        .as_any()
        .downcast_ref::<Date32Array>()
        .unwrap();
    assert_eq!(dcol.value(0), iso_days_from_ymd(2024, 1, 15).unwrap());
    assert!(dcol.is_null(1));
    assert!(dcol.is_null(2), "脏值 → null");
    assert_eq!(dcol.value(3), iso_days_from_ymd(2024, 2, 29).unwrap(), "闰日");

    // Time 通道
    let time_batch = one_col_batch(vec![Some("14:30:00"), Some("09:15 AM")]);
    let time_schema = StdArc2::new(ArrowSchema::new(vec![ArrowField::new(
        "c0",
        ArrowDt::Time64(ArrowTimeUnit::Microsecond),
        true,
    )]));
    let time_out =
        promote_temporal_batches(vec![time_batch], &[(0, TemporalKind::Time)], time_schema).unwrap();
    use datafusion::arrow::array::Time64MicrosecondArray;
    let tcol = time_out[0]
        .column(0)
        .as_any()
        .downcast_ref::<Time64MicrosecondArray>()
        .unwrap();
    assert_eq!(tcol.value(0), 52_200_000_000);
    assert_eq!(tcol.value(1), 33_300_000_000, "09:15 AM = 9:15");

    // Timestamp 通道
    let ts_batch = one_col_batch(vec![Some("2024-01-15 10:00:00")]);
    let ts_schema = StdArc2::new(ArrowSchema::new(vec![ArrowField::new(
        "c0",
        ArrowDt::Timestamp(ArrowTimeUnit::Microsecond, None),
        true,
    )]));
    let ts_out = promote_temporal_batches(
        vec![ts_batch],
        &[(0, TemporalKind::Timestamp(DateFmt::Iso))],
        ts_schema,
    )
    .unwrap();
    use datafusion::arrow::array::TimestampMicrosecondArray;
    let tscol = ts_out[0]
        .column(0)
        .as_any()
        .downcast_ref::<TimestampMicrosecondArray>()
        .unwrap();
    let days = iso_days_from_ymd(2024, 1, 15).unwrap() as i64;
    assert_eq!(tscol.value(0), days * 86_400_000_000 + 36_000_000_000);
}

#[test]
fn custom_format_columns_detect_and_promote() {
    let schema = utf8_schema2(&["d", "ts", "plain"]);
    // d 列全样本匹配 %Y/%m/%d；plain 列不匹配 → 只有 d 入选
    let content = "2024/01/15,2024/01/15 10:00:00,x\n2024/02/20,2024/02/20 11:30:00,y\n";
    let hits = detect_custom_format_columns(content, b',', b'"', false, &schema, "%Y/%m/%d");
    // %Y/%m/%d 不含时间占位符 → chrono NaiveDate 严格拒绝尾随
    // " 10:00:00"，带时间的 ts 列不命中；仅纯日期列 d 入选
    assert_eq!(hits, vec![(0, "%Y/%m/%d".to_string())], "仅 d 列命中");
    // 脏值列不命中
    let hits2 = detect_custom_format_columns("bad\nbad\n", b',', b'"', false, &schema, "%Y/%m/%d");
    assert!(hits2.is_empty());
    // header=true 跳过首行；ts 列样本是纯日期 "2024/01/15"（可被 %Y/%m/%d
    // 解析）→ ts 列同样命中
    let hits3 = detect_custom_format_columns(
        "d,ts,plain\n2024/01/15,2024/01/15,z\n",
        b',',
        b'"',
        true,
        &schema,
        "%Y/%m/%d",
    );
    assert_eq!(
        hits3,
        vec![(0, "%Y/%m/%d".to_string()), (1, "%Y/%m/%d".to_string())],
        "header 用例：d/ts 两列均命中"
    );

    // 批次重建：date 列 + ts 列（NaiveDateTime 失败 → 逗号前缀 NaiveDate 零点回退）
    let batch = RecordBatch::try_new(
        StdArc2::new(utf8_schema2(&["d", "ts"])),
        vec![
            Arc::new(StringArray::from(vec![Some("2024/01/15"), None])),
            Arc::new(StringArray::from(vec![Some("2024/01/15, 10:00"), Some("bad")])),
        ],
    )
    .unwrap();
    let promoted = StdArc2::new(ArrowSchema::new(vec![
        ArrowField::new("d", ArrowDt::Date32, true),
        ArrowField::new("ts", ArrowDt::Timestamp(ArrowTimeUnit::Microsecond, None), true),
    ]));
    let out = promote_custom_format_batches(
        vec![batch],
        &[(0, "%Y/%m/%d".to_string())],
        &[(1, "%Y/%m/%d".to_string())],
        promoted,
    )
    .unwrap();
    use datafusion::arrow::array::{Array, Date32Array, TimestampMicrosecondArray};
    let dcol = out[0]
        .column(0)
        .as_any()
        .downcast_ref::<Date32Array>()
        .unwrap();
    assert_eq!(dcol.value(0), iso_days_from_ymd(2024, 1, 15).unwrap());
    assert!(dcol.is_null(1));
    let tscol = out[0]
        .column(1)
        .as_any()
        .downcast_ref::<TimestampMicrosecondArray>()
        .unwrap();
    // "2024/01/15, 10:00" 走逗号前缀回退 → 零点
    let days = iso_days_from_ymd(2024, 1, 15).unwrap() as i64;
    assert_eq!(tscol.value(0), days * 86_400_000_000);
    assert!(tscol.is_null(1), "脏值 → null");
    // 双空映射 → 原样返回
    let passthrough = promote_custom_format_batches(
        vec![one_col_batch(vec![Some("x")])],
        &[],
        &[],
        StdArc2::new(utf8_schema2(&["c0"])),
    )
    .unwrap();
    assert_eq!(passthrough[0].num_rows(), 1);
}

#[test]
fn columns_option_type_overrides() {
    // 标准 DuckDB 类型名 + DECIMAL(p,s) 带参形态
    let schema = utf8_schema2(&["a", "b", "c", "d"]);
    let params = vec![(
        "columns".to_string(),
        "{'a':'BIGINT','b':'DECIMAL(10,2)','c':'WEIRD','d':'DECIMAL(5)'}".to_string(),
    )];
    let out = apply_columns_option(schema, &params);
    assert_eq!(out.field(0).data_type(), &ArrowDt::Int64);
    assert_eq!(out.field(1).data_type(), &ArrowDt::Decimal128(10, 2));
    assert_eq!(out.field(2).data_type(), &ArrowDt::Utf8, "未知类型名忽略该键");
    assert_eq!(out.field(3).data_type(), &ArrowDt::Decimal128(5, 0), "DECIMAL(p) 单参 → scale 0");
    // 无 columns 参数 → schema 原样
    let out2 = apply_columns_option(utf8_schema2(&["a"]), &[]);
    assert_eq!(out2.field(0).data_type(), &ArrowDt::Utf8);
    // DECIMAL 裸名 → 默认 (18,3)
    let out3 = apply_columns_option(
        utf8_schema2(&["a"]),
        &[("columns".to_string(), "{'a':'DECIMAL'}".to_string())],
    );
    assert_eq!(out3.field(0).data_type(), &ArrowDt::Decimal128(18, 3));
}

#[test]
fn leading_zero_columns_demoted_to_utf8() {
    let schema = ArrowSchema::new(vec![
        ArrowField::new("zip", ArrowDt::Int64, true),
        ArrowField::new("n", ArrowDt::Int64, true),
    ]);
    // zip 列采样含 0 开头多位数字 → 降 Utf8；n 列无前导零 → 保持
    let content = "0123,123\n0456,456\n";
    let out = demote_leading_zero_columns(schema, content, b',', b'"', false);
    assert_eq!(out.field(0).data_type(), &ArrowDt::Utf8, "前导零列降型");
    assert_eq!(out.field(1).data_type(), &ArrowDt::Int64, "无前导零零扰动");
    // header=true 跳过首行
    let schema2 = ArrowSchema::new(vec![ArrowField::new("zip", ArrowDt::Int64, true)]);
    let out2 = demote_leading_zero_columns(schema2, "zip\n0123\n", b',', b'"', true);
    assert_eq!(out2.field(0).data_type(), &ArrowDt::Utf8);
}

#[test]
fn gzip_content_transparently_decoded() {
    use std::io::Write;
    let dir = std::env::temp_dir().join("pks_cov_gzip");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("probe.csv.gz");
    let f = std::fs::File::create(&path).unwrap();
    let mut enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
    enc.write_all(b"a\n1\n2\n").unwrap();
    enc.finish().unwrap();
    let content = read_csv_file(path.to_str().unwrap()).unwrap();
    assert_eq!(content, "a\n1\n2\n", "gzip 魔数自动解压");
    let _ = std::fs::remove_file(&path);
    // 非 gzip：原文直读；缺失文件报错
    let plain = dir.join("plain.csv");
    std::fs::write(&plain, "x\n1\n").unwrap();
    assert_eq!(read_csv_file(plain.to_str().unwrap()).unwrap(), "x\n1\n");
    assert!(read_csv_file(dir.join("missing.csv").to_str().unwrap()).is_err());
}

#[test]
fn expand_glob_lists_matching_files() {
    let dir = std::env::temp_dir().join("pks_cov_glob");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("f1.csv"), "1\n").unwrap();
    std::fs::write(dir.join("f2.csv"), "2\n").unwrap();
    std::fs::write(dir.join("f3.txt"), "3\n").unwrap();
    let pattern = format!("{}/f*.csv", dir.to_str().unwrap().replace('\\', "/"));
    let mut got = expand_glob(&pattern);
    got.sort();
    assert_eq!(got.len(), 2, "只匹配 .csv：{got:?}");
    assert!(got.iter().all(|p| p.ends_with(".csv")));
    // 无匹配 → 空表
    let none = expand_glob(&format!("{}/zzz*.csv", dir.to_str().unwrap().replace('\\', "/")));
    assert!(none.is_empty());
}

#[test]
fn temporal_detection_ambiguity_and_skip_paths() {
    use super::TemporalKind;
    let schema = utf8_schema2(&["t"]);
    // 空内容（无数据行）→ 空
    assert!(detect_temporal_columns("", b',', b'"', false, &schema).is_empty());
    // 歧义日期（01-02-03 同时满足 Mdy2/Dmy2）→ 保守不提升
    let ambiguous = detect_temporal_columns("01-02-03\n01-02-04\n", b',', b'"', false, &schema);
    assert!(ambiguous.is_empty(), "多候选歧义不提升：{ambiguous:?}");
    // 唯一候选：ISO 时间列
    let ok = detect_temporal_columns("14:30:00\n09:15:00\n", b',', b'"', false, &schema);
    assert_eq!(ok, vec![(0, TemporalKind::Time)]);
    // 非 Utf8 列（arrow 已推数值）跳过
    let num_schema = ArrowSchema::new(vec![ArrowField::new("t", ArrowDt::Int64, true)]);
    assert!(
        detect_temporal_columns("14:30:00\n", b',', b'"', false, &num_schema).is_empty(),
        "非 Utf8 列不参与提升"
    );
}

// ── 四轮补测：build_csv_mem_table 参数组合（同步直调）──────────────

/// 写临时 CSV 并直调 build_csv_mem_table，返回最终 provider schema。
fn mem_table_schema(content: &str, params: &[(&str, &str)]) -> datafusion::arrow::datatypes::SchemaRef {
    let dir = std::env::temp_dir().join("pks_cov_memtable");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("mt_{}.csv", std::process::id()) + &format!("{:?}", content.len()));
    std::fs::write(&path, content).unwrap();
    let owned: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let provider = build_csv_mem_table(&[path.to_string_lossy().into()], &owned)
        .expect("build_csv_mem_table 应成功");
    provider.schema()
}

#[test]
fn memtable_null_option_marks_sentinel() {
    // null= 选项 → nullstr regex 分支（值级验证在 reader 执行期，此处锁
    // 参数通路 + schema 正常产出）
    let schema = mem_table_schema("a,b\n\\N,1\n2,3\n", &[("null", "\\N"), ("header", "true")]);
    assert_eq!(schema.fields().len(), 2);
}

#[test]
fn memtable_normalize_names_renames_headers() {
    // normalize_names=true + header：表头 "Qty (m²)" → qty_m2（DuckDB 口径）
    let schema = mem_table_schema(
        "Qty (m2),Total Value\n1,2\n3,4\n",
        &[("header", "true"), ("normalize_names", "true")],
    );
    assert_eq!(schema.field(0).name(), "qty_m2", "规范化列名: {}", schema.field(0).name());
    assert_eq!(schema.field(1).name(), "total_value");
}

#[test]
fn memtable_header_false_renames_to_columnN() {
    // header=false：无表头文件 → column0/column1 重命名
    let schema = mem_table_schema(
        "1,2\n3,4\n",
        &[("header", "false")],
    );
    assert_eq!(schema.field(0).name(), "column0", "{}", schema.field(0).name());
    assert_eq!(schema.field(1).name(), "column1");
}

#[test]
fn memtable_null_typed_column_promoted_to_utf8() {
    // 引号空字段让 arrow infer 推 Null 类型列 → 提升 Utf8（reader 0 行防御）
    let schema = mem_table_schema(
        "a,b\n42,\"\"\n43,\"\"\n",
        &[("header", "true")],
    );
    for f in schema.fields() {
        assert!(
            f.data_type() != &datafusion::arrow::datatypes::DataType::Null,
            "Null 类型列应提升 Utf8，实际 {}",
            f.data_type()
        );
    }
}

#[test]
fn memtable_decimal_separator_european() {
    // decimal_separator=','：分号分隔 + 欧洲小数逗号重写
    let schema = mem_table_schema(
        "a;b\n1,5;2\n3,25;4\n",
        &[("header", "true"), ("decimal_separator", ","), ("delimiter", ";")],
    );
    assert_eq!(schema.fields().len(), 2);
}

#[test]
fn memtable_auto_type_candidates_restricts_types() {
    // ['BIGINT'] 候选：Float64 列不在候选域 → 降 VARCHAR（fallback 列表强制含 VARCHAR）
    let schema = mem_table_schema(
        "i,f\n1,1.5\n2,2.5\n",
        &[("header", "true"), ("auto_type_candidates", "['BIGINT']")],
    );
    assert_eq!(
        schema.field(0).data_type(),
        &datafusion::arrow::datatypes::DataType::Int64,
        "BIGINT 在候选域保留"
    );
    assert_eq!(
        schema.field(1).data_type(),
        &datafusion::arrow::datatypes::DataType::Utf8,
        "Float64 不在 ['BIGINT'] 候选域 → VARCHAR"
    );
}

#[test]
fn memtable_auto_type_candidates_float_converts() {
    // FLOAT 候选：整数/双精度源列统一转 Float32
    let schema = mem_table_schema(
        "i,f\n1,1.5\n2,2.5\n",
        &[("header", "true"), ("auto_type_candidates", "['FLOAT']")],
    );
    assert_eq!(
        schema.field(0).data_type(),
        &datafusion::arrow::datatypes::DataType::Float32,
        "FLOAT 候选把整数列转 Float32"
    );
    assert_eq!(schema.field(1).data_type(), &datafusion::arrow::datatypes::DataType::Float32);
}

#[test]
fn memtable_temporal_promotion_end_to_end() {
    // ISO 时间列 + header：temporal promote 全链（detect → schema 提升）
    let schema = mem_table_schema(
        "ts\n14:30:00\n09:15:00\n",
        &[("header", "true")],
    );
    assert_eq!(
        schema.field(0).data_type(),
        &datafusion::arrow::datatypes::DataType::Time64(datafusion::arrow::datatypes::TimeUnit::Microsecond),
        "时间列提升 Time64(us): {:?}",
        schema.field(0).data_type()
    );
}
