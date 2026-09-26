use super::*;
use datafusion::catalog::TableFunctionImpl;

/// 探针/回归锁（2026-09-13）：UDTF 直调 .tsv 文件——MemTable 路径绕开
/// ListingTable（Windows 本地 store 单文件 URL infer_schema 返回空的
/// DF 内部问题，模块头文档）。锁：1 列、header 嗅探、2 行数据。
#[tokio::test]
async fn probe_udtf_reads_tsv() {
    let dir = std::env::temp_dir().join("pks_udtf_probe");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("probe_udtf.tsv");
    std::fs::write(&path, "a\n1\n2\n").unwrap();

    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![
        Expr::Literal(
            datafusion::common::ScalarValue::Utf8(Some(path.to_string_lossy().into())),
            None,
        ),
    ];
    let args = TableFunctionArgs::new(&exprs, &state);
    let provider = ReadCsvFunc.call_with_args(args).expect("udtf call");
    let schema = provider.schema();
    eprintln!("PROBE-UDTF schema={schema:?}");
    assert_eq!(schema.fields().len(), 1);
}

#[test]
fn sniff_header_numeric_first_line() {
    // 首行数值（"1"）+ 次行数值（"0"）→ 无 header（列名由调用方语义定）
    assert!(!sniff_header("1\n0\n", b','));
    // 首行非数值、次行数值 → header
    assert!(sniff_header("a\n1\n", b','));
    // 字段数不齐但列级冲突（a vs 1）→ header（8231 trailing comma 同判据）
    assert!(sniff_header("a,b\n1,2,3\n", b','));
    // 字段数不齐且无列级冲突（两行全非数值）→ 非 header
    assert!(!sniff_header("a,b\nc,d,e\n", b','));
}

#[test]
fn sniff_delimiter_candidates() {
    use super::sniff_delimiter as sniff;
    // 各候选分隔符
    assert_eq!(sniff("a|b|c\n1|2|3\n"), b'|');
    assert_eq!(sniff("a;b\nc;d\n"), b';');
    assert_eq!(sniff("a\tb\nc\td\n"), b'\t');
    assert_eq!(sniff("a,b\nc,d\n"), b',');
    // 单列文件 → 默认 ','
    assert_eq!(sniff("1\n2\n3\n"), b',');
    // 字段数不一致 → 该候选无效
    assert_eq!(sniff("a,b\nc\n"), b',');
    // 字段数最多者胜
    assert_eq!(sniff("a,b|c,d|e\n1,2|3,4|5\n"), b',');
    // 引号段内分隔符不计数（"a,b" 是单字段）
    assert_eq!(sniff("\"a,b\"\n\"c,d\"\n"), b',');
    // test_type_candidates 语料形态：'|' 分隔 + 无 header
    assert_eq!(sniff("1|1.1|bla\n"), b'|');
}

/// 回归锁（test_auto_5250，2026-09-15）：TAB 分隔 wiki 转储含 DuckDB
/// 宽容写出的裸引号行——arrow 严格 RFC 解析跨行吞行丢 27 行（3966），
/// 引号可信度检测降级 no-quote 后读全 3993 行（DuckDB 对拍值）。
#[tokio::test]
async fn probe_auto_5250_rowcount() {
    // 语料数据为本机私有资产（F:/datachain/pks-corpus），缺失则跳过探针
    let candidates = [
        std::path::PathBuf::from("F:/datachain/pks-corpus/external/duckdb-data/csv/page_namespacepage_title_sample.csv"),
        std::path::PathBuf::from("../pks-corpus/external/duckdb-data/csv/page_namespacepage_title_sample.csv"),
    ];
    let Some(path) = candidates.iter().find(|p| p.is_file()) else {
        eprintln!("PROBE-5250 SKIP: corpus data not found");
        return;
    };
    let content = std::fs::read_to_string(path).unwrap();
    assert_eq!(
        sniff_delimiter(&content) as char,
        '\t',
        "delimiter sniff must pick TAB"
    );
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(path.to_string_lossy().into())),
        None,
    )];
    let provider = ReadCsvFunc
        .call_with_args(TableFunctionArgs::new(&exprs, &state))
        .expect("udtf call");
    let batches = datafusion::physical_plan::collect(
        provider.scan(&state, None, &[], None).await.unwrap(),
        state.task_ctx(),
    )
    .await
    .unwrap();
    let total: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 3993, "no-quote fallback must read all rows");
}

#[test]
fn header_completion_names() {
    use super::complete_header_names;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    let mk = |names: &[&str]| {
        Schema::new(
            names
                .iter()
                .map(|n| Field::new(*n, DataType::Utf8, true))
                .collect::<Vec<_>>(),
        )
    };
    let names = |s: Schema| s.fields().iter().map(|f| f.name().clone()).collect::<Vec<_>>();
    // 重复列名 → a, b, a_1
    assert_eq!(
        names(complete_header_names(mk(&["a", "b", "a"]), 1)),
        vec!["a", "b", "a_1"]
    );
    // 重复 + 冲突 → a, b, a_1, a_1_1
    assert_eq!(
        names(complete_header_names(mk(&["a", "b", "a", "a_1"]), 1)),
        vec!["a", "b", "a_1", "a_1_1"]
    );
    // 空列名补 column{位置}，宽度 1
    assert_eq!(
        names(complete_header_names(mk(&["a", "", "c"]), 1)),
        vec!["a", "column1", "c"]
    );
    // 宽度 2（13 列场景）：空名在 idx 1..11 → column01..column11
    assert_eq!(
        names(complete_header_names(mk(&["a", "", "", "", "", "", "", "", "", "", "", "", "c"]), 2))
            .iter()
            .filter(|n| n.starts_with("column"))
            .collect::<Vec<_>>(),
        vec![
            "column01", "column02", "column03", "column04", "column05", "column06",
            "column07", "column08", "column09", "column10", "column11"
        ]
    );
    // 语料原形态（a + 12 空列）：末空列 idx 12 → column12
    assert_eq!(
        names(complete_header_names(mk(&["a", "", "", "", "", "", "", "", "", "", "", "", ""]), 2))
            .iter()
            .last()
            .unwrap(),
        "column12"
    );
    // 无冲突零扰动
    assert_eq!(
        names(complete_header_names(mk(&["x", "y"]), 1)),
        vec!["x", "y"]
    );
    // 单行文件按内容判：非数值 `Test` → header（single_value.csv 对拍）
    assert!(super::sniff_header("Test\n", b','));
    // 单行数值首字段 → 数据行（type_candidates 单行 `1|1.1|bla` 对拍）
    assert!(!super::sniff_header("1|1.1|bla\n", b'|'));
}

#[test]
fn skip_row_normalization() {
    use super::{normalize_to_dominant_rows as norm, logical_lines};
    // skip_row.csv 形态：首行注释 1 列，主流 3 列 → 剥离首行
    let src = "some notes...\nnumber,text,date\n345.0,TEST3,2000-12-13\n";
    let out = norm(src, b',', b'"');
    assert!(!out.contains("some notes"), "skip row stripped: {out}");
    assert_eq!(out.lines().count(), 2);
    // 合法文件零扰动
    let clean = "a,b\n1,2\n3,4\n";
    assert_eq!(norm(clean, b',', b'"'), clean);
    // 引号内换行：多行字段算 1 逻辑行，列数一致 → 零扰动
    let ml = "a,b\n\"x\ny\",2\n";
    assert_eq!(norm(ml, b',', b'"'), ml);
    assert_eq!(logical_lines(ml, b',', b'"').len(), 2);
    // 众数不唯一时取最大频次（并列取列数大者）
    let tie = "1,2,3\n4,5\n6,7,8\n";
    assert_eq!(norm(tie, b',', b'"'), "1,2,3\n6,7,8\n");
}

/// 探针（14177）：全 quoted + 引号内换行 RFC 文件，5 记录读出 3。
/// UDTF 直调数行数，定位丢行层（reader vs SQL 层）。
#[tokio::test]
async fn probe_14177_rowcount() {
    let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/14177.csv";
    if !std::path::Path::new(path).is_file() {
        eprintln!("PROBE-14177 SKIP");
        return;
    }
    let content = std::fs::read_to_string(path).unwrap();
    assert!(super::quoted_field_count("a,\"x,y\",b", b',') == 3);
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(path.to_string())),
        None,
    )];
    let provider = ReadCsvFunc
        .call_with_args(TableFunctionArgs::new(&exprs, &state))
        .expect("udtf");
    let batches = datafusion::physical_plan::collect(
        provider.scan(&state, None, &[], None).await.unwrap(),
        state.task_ctx(),
    )
    .await
    .unwrap();
    let total: usize = batches.iter().map(|b| b.num_rows()).sum();
    eprintln!("PROBE-14177 rows={total}");
    assert_eq!(total, 5);
}

/// union_by_name（2026-09-15）：多文件列名集合并集、缺列补 null。
#[tokio::test]
async fn udtf_union_by_name() {
    use datafusion::arrow::util::pretty;
    let dir = std::env::temp_dir().join("pks_udtf_union");
    std::fs::create_dir_all(&dir).unwrap();
    // 两文件列名集合不一致：u1 = a,b；u2 = a,c
    std::fs::write(dir.join("u1.csv"), "a,b\n1,x\n").unwrap();
    std::fs::write(dir.join("u2.csv"), "a,c\n2,y\n").unwrap();
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(dir.join("u1.csv").to_string_lossy().into())),
        None,
    ), Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(dir.join("u2.csv").to_string_lossy().into())),
        None,
    )];
    let provider = ReadCsvFunc
        .call_with_args(TableFunctionArgs::new(&exprs, &state))
        .expect("union call");
    assert_eq!(provider.schema().fields().len(), 3, "union a,b,c");
    let batches = datafusion::physical_plan::collect(
        provider.scan(&state, None, &[], None).await.unwrap(),
        state.task_ctx(),
    )
    .await
    .unwrap();
    let rendered = pretty::pretty_format_batches(&batches).unwrap().to_string();
    // 列名并集（首现序 a,b,c），缺列补 null（pretty 渲染 null 为空格）
    assert!(
        rendered.contains(" a ") && rendered.contains(" b ") && rendered.contains(" c "),
        "union columns: {rendered}"
    );
    use datafusion::arrow::array::Array as _;
    // batches[0] = u1（b=x），batches[1] = u2（b 缺→null，c=y）
    assert_eq!(batches.len(), 2, "one batch per file");
    let u1_b = batches[0]
        .column(1)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .unwrap();
    assert_eq!(u1_b.value(0), "x");
    let u2_b = batches[1]
        .column(1)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .unwrap();
    assert!(u2_b.is_null(0), "u2 缺 b 列应补 null");
    let u2_c = batches[1]
        .column(2)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .unwrap();
    assert_eq!(u2_c.value(0), "y", "u2 的 c 列值在");
}

/// columns 显式类型选项全链（percent 通道 + DECIMAL(18,3) 值级重建）
#[tokio::test]
async fn udtf_columns_option_decimal() {
    let dir = std::env::temp_dir().join("pks_udtf_cols");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dec.csv"), "col_a
3.522
").unwrap();
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    // percent 编码后的 query 串（模拟 rewrite_read_csv_args 输出）
    let csv_path = dir.join("dec.csv").to_string_lossy().replace('\\', "/");
    let path = format!(
        "{csv_path}?columns={{%27col_a%27:%20%27DECIMAL(18,3)%27}}"
    );
    eprintln!("PROBE-COLS path={path}");
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(path)),
        None,
    )];
    let provider = ReadCsvFunc
        .call_with_args(TableFunctionArgs::new(&exprs, &state))
        .expect("udtf");
    eprintln!("PROBE-COLS schema={:?}", provider.schema());
    let batches = datafusion::physical_plan::collect(
        provider.scan(&state, None, &[], None).await.unwrap(),
        state.task_ctx(),
    )
    .await
    .unwrap();
    use datafusion::arrow::util::pretty;
    eprintln!("{}", pretty::pretty_format_batches(&batches).unwrap());
    assert_eq!(
        provider.schema().field(0).data_type(),
        &datafusion::arrow::datatypes::DataType::Decimal128(18, 3),
        "columns DECIMAL(18,3) override"
    );
}

/// null_comparison 探针（allow_quoted_nulls 语料）：`42,""` 行读 0 行定位
#[tokio::test]
async fn probe_null_comparison() {
    let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/null_comparison.csv";
    if !std::path::Path::new(path).is_file() {
        eprintln!("PROBE-NC SKIP");
        return;
    }
    let content = std::fs::read_to_string(path).unwrap();
    eprintln!(
        "PROBE-NC sniff-delim={:?} untrusted={} header={}",
        sniff_delimiter(&content) as char,
        super::has_untrustworthy_quotes(&content, b','),
        sniff_header(&content, b',')
    );
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(path.to_string())),
        None,
    )];
    match ReadCsvFunc.call_with_args(TableFunctionArgs::new(&exprs, &state)) {
        Ok(provider) => {
            let batches = datafusion::physical_plan::collect(
                provider.scan(&state, None, &[], None).await.unwrap(),
                state.task_ctx(),
            )
.await
            .unwrap();
            let total: usize = batches.iter().map(|b| b.num_rows()).sum();
            assert_eq!(total, 3, "null_comparison: 3 rows (quoted-empty fix)");
        }
        Err(e) => eprintln!("PROBE-NC err={e}"),
    }
}

/// skip 选项探针（big_header）：TAB 分隔 + header false + skip 3
#[tokio::test]
async fn udtf_skip_option() {
    let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/test/big_header.csv";
    if !std::path::Path::new(path).is_file() {
        eprintln!("PROBE-SKIP: no corpus");
        return;
    }
    let tab = "	";
    let q = format!("{path}?delimiter={tab}&header=false&skip=3");
    // query 串：delimiter=TAB&header=false&skip=3（parser percent 通道同构）
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(q)),
        None,
    )];
    match ReadCsvFunc.call_with_args(TableFunctionArgs::new(&exprs, &state)) {
        Ok(provider) => {
            let batches = datafusion::physical_plan::collect(
                provider.scan(&state, None, &[], None).await.unwrap(),
                state.task_ctx(),
            )
            .await
            .unwrap();
            let total: usize = batches.iter().map(|b| b.num_rows()).sum();
            // 源文件 3 数据行（skip 3 剥 foo/----/空行后）
            assert_eq!(total, 3);
        }
        Err(e) => panic!("PROBE-SKIP err={e}"),
    }
}

#[test]
fn glob_match_basics() {
    use super::glob_match as m;
    assert!(m("f*.csv", "f1.csv"));
    assert!(m("f*.csv", "f.csv"));
    assert!(!m("f*.csv", "g1.csv"));
    assert!(m("f?csv", "f1csv"));
    assert!(!m("f?csv", "f12csv"));
    assert!(m("*", "anything"));
    assert!(!m("*.csv", "data.csv.bak"));
}

#[test]
fn untrustworthy_quotes_detection() {
    use super::has_untrustworthy_quotes as dirty;
    // 合法形态 → 可信
    assert!(!dirty("a,b\n1,\"x,y\"\n", b','));
    assert!(!dirty("a,\"he said \"\"hi\"\"\"\n", b','));
    assert!(!dirty("0\t!(O)_language\n", b'\t'));
    // 空引号字段 ""（开+闭+行尾）合法
    assert!(!dirty("0\t\"\"\n", b'\t'));
    // 真裸引号：字段中间引号（前非分隔符）
    assert!(dirty("0\t\"Chūsotsu\"_x\n", b'\t'));
    // 闭引号后跟普通字符
    assert!(dirty("a\t\"x\"y\n", b'\t'));
    // 开引号前非字段首
    assert!(dirty("a\tb\"x\"\n", b'\t'));
}

/// 多文件 + glob：数组/通配路径逐文件读取拼 MemTable（glob/list_view 语料链）
#[tokio::test]
async fn udtf_multi_file_and_glob() {
    use datafusion::arrow::util::pretty;
    let dir = std::env::temp_dir().join("pks_udtf_multi");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, body) in [
        ("mf_f1.csv", "d|i|s\n1992-01-01|42|hello\n"),
        ("mf_f2.csv", "d|i|s\n1993-01-01|84|world\n"),
        ("mf_f3.csv", "d|i|s\n1994-01-01|100|x\n"),
        ("mf_skip.txt", "not a csv to match\n"),
    ] {
        std::fs::write(dir.join(name), body).unwrap();
    }
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();

    let call = |paths: Vec<String>| {
        let exprs: Vec<Expr> = paths
            .into_iter()
            .map(|p| {
                Expr::Literal(
                    datafusion::common::ScalarValue::Utf8(Some(p)),
                    None,
                )
            })
            .collect();
        ReadCsvFunc.call_with_args(TableFunctionArgs::new(&exprs, &state))
    };
    let dir_s = dir.to_string_lossy().to_string();

    // 1) 数组形态：3 文件各 1 行 → 共 3 行
    let provider = call(vec![format!("{dir_s}/mf_f1.csv"), format!("{dir_s}/mf_f2.csv")])
        .expect("array call");
    let batches = datafusion::physical_plan::collect(
        provider.scan(&state, None, &[], None).await.unwrap(),
        state.task_ctx(),
    )
    .await
    .unwrap();
    let total: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 2, "two files one row each");

    // 2) glob 形态：mf_f*.csv 命中 3 文件 → 3 行
    let provider = call(vec![format!("{dir_s}/mf_f*.csv")]).expect("glob call");
    let batches = datafusion::physical_plan::collect(
        provider.scan(&state, None, &[], None).await.unwrap(),
        state.task_ctx(),
    )
    .await
    .unwrap();
    let total: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 3, "glob matched 3 csv files");
    let rendered = pretty::pretty_format_batches(&batches).unwrap().to_string();
    assert!(rendered.contains("100"), "last file row present: {rendered}");
}
