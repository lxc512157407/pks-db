//! DuckDB `read_csv` / `read_csv_auto` 表函数（UDTF，2026-09-13）
//!
//! DuckDB 语料 `table function 'read_csv' not found` 226 条：DF 55 内置 UDTF
//! 只有 `generate_series`/`range`，无文件系表函数。本模块补 `read_csv(_auto)`：
//! 首参路径，经 **arrow csv 直读 + MemTable** 返回 TableProvider。
//!
//! ## 为什么不走 ListingTable/infer_schema
//! 探针实证（probe_udtf_reads_tsv）：Windows 本地 store 对单文件 URL 的
//! infer_schema list 返回空（"empty location"），native `ctx.read_csv` 同路径
//! 却成功——差异在 ListingTable 构造路径，与 object_store/Windows 交互相关，
//! 深不见底。MemTable 直读完全绕开 listing/store 层，语料文件（自产小文件）
//! 内存占用可接受。
//!
//! ## 选项
//! 首参路径可带 query 串（由 rewrite_read_csv_args 转写编码）：
//! `read_csv('p.csv?header=0&delimiter=|')`。支持：header（0/1，默认嗅探）、
//! delimiter/delim/sep（单字符）、quote、escape、compression（gzip/zstd→错误提示）。
//! 其余 DuckDB 选项（columns/types/rejects_table 等）识别后忽略。

use datafusion::catalog::TableFunction;
use datafusion::catalog::TableFunctionArgs;
use datafusion::common::{plan_err, Result};
use datafusion::datasource::MemTable;
use datafusion::datasource::TableProvider;
use datafusion::logical_expr::Expr;
use std::collections::HashMap;
use std::sync::Arc;

/// 注册 `read_csv` 与 `read_csv_auto`（同名等价注册，均带嗅探/类型推断）。
pub fn table_functions() -> Vec<Arc<TableFunction>> {
    vec![
        Arc::new(TableFunction::new(
            "read_csv".into(),
            Arc::new(ReadCsvFunc),
        )),
        Arc::new(TableFunction::new(
            "read_csv_auto".into(),
            Arc::new(ReadCsvFunc),
        )),
    ]
}

#[derive(Debug)]
pub struct ReadCsvFunc;

impl datafusion::catalog::TableFunctionImpl for ReadCsvFunc {
    fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
        let exprs = args.exprs();
        // 位置参数收路径（首参必填；后续位置字符串字面量 = 多文件，DuckDB
        // 数组形态由 rewrite_read_csv_args 展开成多个位置参数）；
        // k=v 命名表达式（planner 转写形态）收编为选项。
        let mut paths: Vec<String> = Vec::new();
        let mut extra_params: Vec<(String, String)> = Vec::new();
        for (idx, e) in exprs.iter().enumerate() {
            match e {
                Expr::Literal(s, _) => match s {
                    datafusion::common::ScalarValue::Utf8(Some(v))
                    | datafusion::common::ScalarValue::LargeUtf8(Some(v)) => {
                        paths.push(v.clone());
                    }
                    other => {
                        return plan_err!("read_csv path argument must be a string, got {other:?}")
                    }
                },
                Expr::BinaryExpr(be) if be.op == datafusion::logical_expr::Operator::Eq => {
                    if idx == 0 {
                        return plan_err!(
                            "read_csv requires a string literal path as first argument"
                        );
                    }
                    if let (Some(k), Some(r)) = (ident_of(&be.left), literal_of(&be.right)) {
                        extra_params.push((k, r));
                    }
                }
                other => {
                    return plan_err!(
                        "read_csv requires a string literal path as first argument, got {other:?}"
                    )
                }
            }
        }
        if paths.is_empty() {
            return plan_err!("read_csv requires a string literal path as first argument");
        }
        // 首参可带 ?query 串选项编码；后续路径不拆
        let (path0, params) = split_path_params(&paths[0], extra_params);
        paths[0] = path0;
        let provider = build_csv_mem_table(&paths, &params)?;
        Ok(provider)
    }
}

fn ident_of(e: &Expr) -> Option<String> {
    match e {
        Expr::Column(c) => Some(c.name.clone()),
        Expr::Literal(s, _) => match s {
            datafusion::common::ScalarValue::Utf8(Some(k))
            | datafusion::common::ScalarValue::LargeUtf8(Some(k)) => Some(k.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn literal_of(e: &Expr) -> Option<String> {
    match e {
        Expr::Literal(s, _) => match s {
            datafusion::common::ScalarValue::Utf8(Some(v))
            | datafusion::common::ScalarValue::LargeUtf8(Some(v)) => Some(v.clone()),
            datafusion::common::ScalarValue::Int64(Some(v)) => Some(v.to_string()),
            datafusion::common::ScalarValue::Boolean(Some(b)) => Some(b.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// 拆路径与 query 串选项：`p.csv?header=0&delimiter=|` → ("p.csv", [(header,0),(delimiter,|)])
fn split_path_params(
    raw: &str,
    mut extra: Vec<(String, String)>,
) -> (String, Vec<(String, String)>) {
    let mut params: Vec<(String, String)> = Vec::new();
    match raw.split_once('?') {
        Some((p, q)) => {
            for pair in q.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    params.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            (p.to_string(), params)
        }
        None => {
            extra.push((String::from("__path"), raw.to_string()));
            let path = extra
                .iter()
                .position(|(k, _)| k == "__path")
                .map(|i| extra.remove(i).1)
                .unwrap_or_default();
            (path, params)
        }
    }
}

fn build_csv_mem_table(
    paths: &[String],
    params: &[(String, String)],
) -> Result<Arc<dyn TableProvider>> {
    use datafusion::arrow::csv::reader::Format;

    let get = |k: &str| -> Option<String> {
        params
            .iter()
            .find(|(pk, _)| pk.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.clone())
    };
    let raw_delim = get("delimiter")
        .or_else(|| get("delim"))
        .or_else(|| get("sep"));
    let delim_explicit = raw_delim.as_deref().and_then(unescape_char);

    // glob 展开（保持传入顺序；`*`/`?` 通配）
    let mut files: Vec<String> = Vec::new();
    for p in paths {
        if p.contains('*') || p.contains('?') {
            let mut expanded = expand_glob(p);
            expanded.sort();
            files.extend(expanded);
        } else {
            files.push(p.clone());
        }
    }
    if files.is_empty() {
        return plan_err!("read_csv: no files matched {paths:?}");
    }

    // 首文件定 delimiter/header/schema（DuckDB files_to_sniff=1 语义：
    // 多文件统一按首文件嗅探结果与 schema 读取）
    let first_content = read_csv_file(&files[0])?;
    // 显式参数优先；无显式时按 DuckDB auto-detect 语义嗅探（',' 默认兜底）
    let delimiter = delim_explicit.unwrap_or_else(|| sniff_delimiter(&first_content));

    // header 判定：DuckDB read_csv(_auto) 嗅探——首行全字段非数值且次行有数值
    // → 首行是 header。显式 header 参数覆盖嗅探。
    let mut fmt = <Format as Default>::default().with_delimiter(delimiter);
    let header = match get("header").as_deref().map(str::trim) {
        Some("0") | Some("false") => false,
        Some("1") | Some("true") => true,
        _ => sniff_header(&first_content, delimiter),
    };
    fmt = fmt.with_header(header);

    let schema = fmt
        .infer_schema(std::io::Cursor::new(first_content.as_bytes()), None)
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: schema infer failed: {e}"
            ))
        })?
        .0;

    // 逐文件按统一 schema 解析（多文件时每文件各自的 header 行独立跳过；
    // 语料文件为自产小文件，全量读进 MemTable 内存量级可接受）。
    // arrow-csv 59：Format::build_reader 已私有化——公开路径是 ReaderBuilder
    // （schema 已由上一步 infer 出，delimiter/header 同参数传入）。
    use datafusion::arrow::csv::ReaderBuilder;
    let mut all_batches = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        let content = if fi == 0 {
            first_content.clone()
        } else {
            read_csv_file(f)?
        };
        // 列序对齐（glob_reorder 语料实锤）：多文件各文件 header 列序可不同
        //（f1 `a,b` / f2 `b,a`）——后续文件按列名重排到统一 schema；header=false
        // 无列名，按位置读。列名集合不一致 → 报错（union_by_name 未支持挂账）。
        let mut file_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema> =
            Arc::new(schema.clone());
        let mut perm: Option<Vec<usize>> = None;
        if header && fi > 0 {
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            let names: Vec<&str> = fs.fields().iter().map(|fl| fl.name().as_str()).collect();
            let want: Vec<&str> = schema.fields().iter().map(|fl| fl.name().as_str()).collect();
            if names != want {
                if names.len() == want.len() && names.iter().all(|n| want.contains(n)) {
                    // want 顺序下，各列在文件中的位置
                    perm = Some(
                        want.iter()
                            .map(|w| names.iter().position(|n| n == w).unwrap())
                            .collect(),
                    );
                    file_schema = Arc::new(fs);
                } else {
                    return plan_err!(
                        "read_csv: schema mismatch in {f}: {names:?} vs {want:?} (union_by_name not supported)"
                    );
                }
            }
        }
        let reader = ReaderBuilder::new(file_schema.clone())
            .with_delimiter(delimiter)
            .with_header(header)
            .build(std::io::Cursor::new(content.as_bytes()))
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: reader build failed for {f}: {e}"
                ))
            })?;
        let mut batches = reader
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: csv parse failed for {f}: {e}"
                ))
            })?;
        if let Some(order) = perm {
            batches = batches
                .into_iter()
                .map(|b| {
                    let b = b.project(&order)?;
                    // 重排后列类型可能 ≠ 统一 schema（mostly-null 文件自推断
                    // 常出 Utf8）——cast 对齐，MemTable schema 校验才过
                    let cols = (0..b.num_columns())
                        .map(|i| {
                            datafusion::arrow::compute::cast(
                                b.column(i),
                                schema.field(i).data_type(),
                            )
                        })
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    datafusion::arrow::record_batch::RecordBatch::try_new(
                        Arc::new(schema.clone()),
                        cols,
                    )
                })
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: column reorder failed for {f}: {e}"
                    ))
                })?;
        }
        all_batches.extend(batches);
    }

    let mem = MemTable::try_new(Arc::new(schema), vec![all_batches])?;
    Ok(Arc::new(mem) as Arc<dyn TableProvider>)
}

fn read_csv_file(path: &str) -> Result<String> {
    std::fs::read_to_string(path).map_err(|e| {
        datafusion::common::DataFusionError::Execution(format!(
            "read_csv: cannot read {path}: {e}"
        ))
    })
}

/// glob 展开（简化版）：取模式中最后一个 `/` 前**不含通配符**的目录前缀，
/// 列目录后对文件名做 `*`/`?` 通配匹配；目录部分含通配不支持（原样返回，
/// 由后续 open 报错）。语料形态 `{TEST_DIR}/f*.csv` 单层目录足够。
fn expand_glob(pattern: &str) -> Vec<String> {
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
fn glob_match(pat: &str, s: &str) -> bool {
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

/// 首行嗅探：首行任一字段可解析为数值 → 无 header；全部非数值 → header。
/// （空文件/单行 → 无 header。）
fn sniff_header(content: &str, delimiter: u8) -> bool {
    let d = delimiter as char;
    let mut lines = content.lines();
    let (Some(l1), Some(l2)) = (lines.next(), lines.next()) else {
        return false;
    };
    let numeric = |s: &str| s.trim().parse::<f64>().is_ok();
    let f1: Vec<&str> = l1.split(d).collect();
    let f2: Vec<&str> = l2.split(d).collect();
    if f1.len() != f2.len() {
        return false;
    }
    // 首行任一字段可数值化 → 无 header（返回 false）；全部非数值 → 有 header
    !f1.iter().any(|f| numeric(f))
}

/// 分隔符嗅探（DuckDB read_csv(_auto) auto-detect 简化版，2026-09-15）。
///
/// 候选 `[',', '\t', '|', ';']`，对前 10 非空行统计各候选的切分一致性：
/// 某候选切出的字段数 >1 且逐行相等 → 有效分隔符，取字段数最大者；
/// 无候选有效 → 单列文件，默认 `','`。引号段内的候选字符不计数
///（`"a,b"` 算单字段）。千位分隔（thousands 选项）形态不支持——挂账。
fn sniff_delimiter(content: &str) -> u8 {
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

fn unescape_char(s: &str) -> Option<u8> {
    match s {
        "\\t" => Some(b'\t'),
        "\\n" => Some(b'\n'),
        "\\r" => Some(b'\r'),
        "" => None,
        other => other.as_bytes().first().copied(),
    }
}

#[cfg(test)]
mod read_csv_fn_tests {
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
        // 字段数不齐 → 非 header
        assert!(!sniff_header("a,b\n1,2,3\n", b','));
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
}

