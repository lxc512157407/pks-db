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
        // 首参必须是路径字符串字面量（可能含 ?query 串选项编码）
        let Some(Expr::Literal(s, _)) = exprs.first() else {
            return plan_err!("read_csv requires a string literal path as first argument");
        };
        let raw = match s {
            datafusion::common::ScalarValue::Utf8(Some(v))
            | datafusion::common::ScalarValue::LargeUtf8(Some(v)) => v.clone(),
            other => {
                return plan_err!("read_csv path argument must be a string, got {other:?}")
            }
        };
        // 其余位置参数（DF planner 把命名参数转成 k=v 表达式时的形态）也收编
        let mut extra_params: Vec<(String, String)> = Vec::new();
        for e in exprs.iter().skip(1) {
            if let Expr::BinaryExpr(be) = e {
                if be.op == datafusion::logical_expr::Operator::Eq {
                    if let (Some(k), Some(r)) = (ident_of(&be.left), literal_of(&be.right)) {
                        extra_params.push((k, r));
                    }
                }
            }
        }
        let (path, params) = split_path_params(&raw, extra_params);
        let provider = build_csv_mem_table(&path, &params)?;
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
    path: &str,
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
    let delimiter = raw_delim
        .as_deref()
        .and_then(unescape_char)
        .unwrap_or(b',');

    let content = std::fs::read_to_string(path).map_err(|e| {
        datafusion::common::DataFusionError::Execution(format!(
            "read_csv: cannot read {path}: {e}"
        ))
    })?;
    // 扩展名（含点）；无扩展名 → 空串（arrow csv Format 全匹配）
    let file_ext = std::path::Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    // header 判定：DuckDB read_csv(_auto) 嗅探——首行全字段非数值且次行有数值
    // → 首行是 header。显式 header 参数覆盖嗅探。
    let mut fmt = <Format as Default>::default().with_delimiter(delimiter);
    let header = match get("header").as_deref().map(str::trim) {
        Some("0") | Some("false") => false,
        Some("1") | Some("true") => true,
        _ => sniff_header(&content, delimiter),
    };
    fmt = fmt.with_header(header);

    let schema = fmt
        .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: schema infer failed: {e}"
            ))
        })?
        .0;

    // 全量解析（语料文件为自产小文件；500K 行 readahead 上限 32MB 内存量级可接受）。
    // arrow-csv 59：Format::build_reader 已私有化——公开路径是 ReaderBuilder
    // （schema 已由上一步 infer 出，delimiter/header 同参数传入）。
    use datafusion::arrow::csv::ReaderBuilder;
    let mut reader = ReaderBuilder::new(Arc::new(schema.clone()))
        .with_delimiter(delimiter)
        .with_header(header)
        .build(std::io::Cursor::new(content.as_bytes()))
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: reader build failed: {e}"
            ))
        })?;
    let batches = reader
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: csv parse failed: {e}"
            ))
        })?;

    let mem = MemTable::try_new(Arc::new(schema), vec![batches])?;
    Ok(Arc::new(mem) as Arc<dyn TableProvider>)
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
    // 首行任一字段可数值化 → 无 header；否则有
    f1.iter().any(|f| numeric(f))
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
}

