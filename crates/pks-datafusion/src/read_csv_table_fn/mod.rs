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

/// 注册 `read_csv` / `read_csv_auto` / `sniff_csv`（前两者同名等价，均带
/// 嗅探/类型推断；sniff_csv 返回列元数据单行表——normalize_names 语料）。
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
        Arc::new(TableFunction::new(
            "sniff_csv".into(),
            Arc::new(SniffCsvFunc),
        )),
    ]
}

/// `sniff_csv('f.csv'[, normalize_names=...])` → 单行 `columns` 列
/// （DuckDB：columns = [{'name': n, 'type': T}, ...] 的 SQL 字面量渲染）。
#[derive(Debug)]
pub struct SniffCsvFunc;

impl datafusion::catalog::TableFunctionImpl for SniffCsvFunc {
    fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
        let exprs = args.exprs();
        let Some(Expr::Literal(s, _)) = exprs.first() else {
            return plan_err!("sniff_csv requires a string literal path as first argument");
        };
        let raw = match s {
            datafusion::common::ScalarValue::Utf8(Some(v)) => v.clone(),
            other => {
                return plan_err!("sniff_csv path argument must be a string, got {other:?}")
            }
        };
        let (path, params) = split_path_params(&raw, Vec::new());
        let get = |k: &str| -> Option<String> {
            params
                .iter()
                .find(|(pk, _)| pk.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.clone())
        };
        let content = read_csv_file(&path)?;
        let delimiter = get("delimiter")
            .or_else(|| get("delim"))
            .or_else(|| get("sep"))
            .and_then(|v| unescape_char(&v))
            .unwrap_or_else(|| sniff_delimiter(&content));
        let header = match get("header").as_deref().map(|v| v.trim().to_ascii_lowercase()) {
            Some(ref v) if v == "0" || v == "false" => false,
            Some(ref v) if v == "1" || v == "true" => true,
            _ => sniff_header(&content, delimiter),
        };
        let quote = get("quote").and_then(|v| unescape_char(&v)).unwrap_or(b'"');
        let norm = get("normalize_names")
            .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
            .unwrap_or(false);

        // 嗅探 schema（复用 read_csv 同款管线：skip 行剥离 + 类型推断）
        use datafusion::arrow::csv::reader::Format;
        let content_n = normalize_to_dominant_rows(&content, delimiter, quote);
        let fmt = <Format as Default>::default()
            .with_delimiter(delimiter)
            .with_header(header);
        let (schema, _) = fmt
            .infer_schema(std::io::Cursor::new(content_n.as_bytes()), None)
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "sniff_csv: schema infer failed: {e}"
                ))
            })?;
        // 渲染 DuckDB SQL 字面量：[{'name': a, 'type': BIGINT}, ...]
        //（类型名 DuckDB 口径：Int64→BIGINT、Utf8→VARCHAR……与 typeof 映射一致）
        let duck_name = |dt: &datafusion::arrow::datatypes::DataType| -> String {
            use datafusion::arrow::datatypes::DataType;
            match dt {
                DataType::Int64 => "BIGINT".into(),
                DataType::Int32 => "INTEGER".into(),
                DataType::Int16 => "SMALLINT".into(),
                DataType::Int8 => "TINYINT".into(),
                DataType::Float64 => "DOUBLE".into(),
                DataType::Float32 => "FLOAT".into(),
                DataType::Boolean => "BOOLEAN".into(),
                DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "VARCHAR".into(),
                DataType::Date32 | DataType::Date64 => "DATE".into(),
                DataType::Time64(_) | DataType::Time32(_) => "TIME".into(),
                DataType::Timestamp(_, _) => "TIMESTAMP".into(),
                DataType::Decimal128(p, s) => format!("DECIMAL({p},{s})"),
                other => format!("{other:?}").to_ascii_uppercase(),
            }
        };
        let items: Vec<String> = schema
            .fields()
            .iter()
            .map(|f| {
                let name = if norm {
                    normalize_column_name(f.name())
                } else {
                    f.name().clone()
                };
                // DuckDB STRUCT 渲染：字面字段名 name / 'type'（保留字带引号），
                // 值不加引号（14512/test_sniffer_tab 对拍格式）
                format!("{{name: {}, 'type': {}}}", name, duck_name(f.data_type()))
            })
            .collect();
        let rendered = format!("[{}]", items.join(", "));
        let field = datafusion::arrow::datatypes::Field::new("columns", datafusion::arrow::datatypes::DataType::Utf8, true);
        let schema = Arc::new(datafusion::arrow::datatypes::Schema::new(vec![field]));
        let vals = vec![Option::<String>::Some(rendered)];
        let arr = datafusion::arrow::array::StringArray::from(vals);
        let batch = datafusion::arrow::record_batch::RecordBatch::try_new(
            Arc::clone(&schema),
            vec![Arc::new(arr)],
        )
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "sniff_csv: batch build failed: {e}"
            ))
        })?;
        let mem = MemTable::try_new(schema, vec![vec![batch]])?;
        Ok(Arc::new(mem) as Arc<dyn TableProvider>)
    }
}

/// 保序 MemTable（readahead 语料 2026-09-16 实锤修复）：
///
/// `MemTable` 内部 `MemorySourceConfig` 覆盖了 `DataSource::repartitioned`
///（按 batch 均衡拆 N 分区）——`target_partitions=8` 时 489 个 batch 被拆
/// 8 分区，下游 `CoalescePartitionsExec` 按完成序交错拉取 → 窗口函数前的
/// 全局行序被打乱 → `row_number() OVER ()`（空 OVER = 读入序语义）算出
/// 489472/500000 错位行（单文件；gzip 三文件 289760/300000 同理）。
///
/// DuckDB 语义：CSV 扫描保持文件读入序（read_ahead 保序设计）。本 provider
/// 包装同一份 `MemorySourceConfig`，但 `repartitioned` 落 trait 默认
/// `None`（不支持改分区）→ 物理计划保持单分区 → 行序天然稳定。代价是
/// 扫描不并行（语料文件为自产小文件，可接受；与 MemTable 直读的既有
/// 单线程全量读取路径一致，无性能回退）。
#[derive(Debug)]
pub struct OrderPreservingMemTable {
    schema: Arc<datafusion::arrow::datatypes::Schema>,
    batches: Vec<Vec<datafusion::arrow::record_batch::RecordBatch>>,
}

impl OrderPreservingMemTable {
    pub fn try_new(
        schema: Arc<datafusion::arrow::datatypes::Schema>,
        batches: Vec<Vec<datafusion::arrow::record_batch::RecordBatch>>,
    ) -> Self {
        Self { schema, batches }
    }
}

/// 转发 `MemorySourceConfig` 的不可拆分包装：repartitioned 落默认 None。
#[derive(Debug)]
struct NoRepartitionSource(Arc<dyn datafusion::datasource::source::DataSource>);

impl datafusion::datasource::source::DataSource for NoRepartitionSource {
    fn open(
        &self,
        partition: usize,
        context: Arc<datafusion::execution::TaskContext>,
    ) -> Result<datafusion::execution::SendableRecordBatchStream> {
        self.0.open(partition, context)
    }
    fn fmt_as(
        &self,
        t: datafusion::physical_plan::DisplayFormatType,
        f: &mut std::fmt::Formatter,
    ) -> std::fmt::Result {
        self.0.fmt_as(t, f)
    }
    fn output_partitioning(&self) -> datafusion::physical_expr::Partitioning {
        self.0.output_partitioning()
    }
    fn eq_properties(&self) -> datafusion::physical_expr::EquivalenceProperties {
        self.0.eq_properties()
    }
    fn try_swapping_with_projection(
        &self,
        projection: &datafusion::physical_plan::projection::ProjectionExprs,
    ) -> Result<Option<Arc<dyn datafusion::datasource::source::DataSource>>> {
        self.0.try_swapping_with_projection(projection)
    }
    fn apply_expressions(
        &self,
        f: &mut dyn FnMut(
            &Arc<dyn datafusion::physical_expr::PhysicalExpr>,
        ) -> Result<datafusion::common::tree_node::TreeNodeRecursion>,
    ) -> Result<datafusion::common::tree_node::TreeNodeRecursion> {
        self.0.apply_expressions(f)
    }
    fn partition_statistics(
        &self,
        partition: Option<usize>,
    ) -> Result<Arc<datafusion::physical_plan::Statistics>> {
        self.0.partition_statistics(partition)
    }
    fn with_fetch(
        &self,
        limit: Option<usize>,
    ) -> Option<Arc<dyn datafusion::datasource::source::DataSource>> {
        self.0.with_fetch(limit)
    }
    fn fetch(&self) -> Option<usize> {
        self.0.fetch()
    }
    fn repartitioned(
        &self,
        _target_partitions: usize,
        _repartition_file_min_size: usize,
        _output_ordering: Option<
            datafusion::physical_expr::LexOrdering,
        >,
    ) -> Result<Option<Arc<dyn datafusion::datasource::source::DataSource>>> {
        // 关键：默认 None = 不支持 repartition（对比 MemorySourceConfig 的
        // evenly_by_size 覆盖）——保读入序
        Ok(None)
    }
}

#[async_trait::async_trait]
impl datafusion::catalog::TableProvider for OrderPreservingMemTable {
    fn schema(&self) -> datafusion::arrow::datatypes::SchemaRef {
        Arc::clone(&self.schema)
    }
    fn table_type(&self) -> datafusion::logical_expr::TableType {
        datafusion::logical_expr::TableType::Base
    }
    async fn scan(
        &self,
        _state: &dyn datafusion::catalog::Session,
        projection: Option<&Vec<usize>>,
        _filters: &[datafusion::prelude::Expr],
        limit: Option<usize>,
    ) -> Result<Arc<dyn datafusion::physical_plan::ExecutionPlan>> {
        // 与 MemTable::scan 等价（MemorySourceConfig 全量批 + projection +
        // limit pushdown；MemTable 对内存源也无过滤下推），唯一差异是包一层
        // NoRepartitionSource：DataSource::repartitioned 落默认 None，物理
        // 优化器不会把单分区拆成 RoundRobinBatch(8)
        let cfg = datafusion::datasource::memory::MemorySourceConfig::try_new(
            &self.batches,
            Arc::clone(&self.schema),
            projection.cloned(),
        )?;
        use datafusion::datasource::source::DataSource as _;
        let cfg = match cfg.with_fetch(limit) {
            Some(c) => c,
            None => Arc::new(cfg) as Arc<dyn datafusion::datasource::source::DataSource>,
        };
        Ok(datafusion::datasource::source::DataSourceExec::from_data_source(
            NoRepartitionSource(cfg),
        ))
    }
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

/// percent 解码（%XX → 字节）。parser 侧 percent_encode 的逆变换。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 && i + 2 < b.len() + 1 {
            if let (Some(h), Some(l)) = (b.get(i + 1), b.get(i + 2)) {
                let hex = |c: u8| -> Option<u8> {
                    match c {
                        b'0'..=b'9' => Some(c - b'0'),
                        b'a'..=b'f' => Some(c - b'a' + 10),
                        b'A'..=b'F' => Some(c - b'A' + 10),
                        _ => None,
                    }
                };
                if let (Some(hv), Some(lv)) = (hex(*h), hex(*l)) {
                    out.push(hv * 16 + lv);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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
                    // percent 解码（columns={...} 等结构值的编码通道，见
                    // parser.rs percent_encode——query 串结构符安全传输）。
                    // 值只 percent 解码**不 trim**——delimiter=TAB 等空白值
                    // 会被 trim 吞（big_header 实锤：TAB 分隔文件被当单列）。
                    params.push((percent_decode(k.trim()), percent_decode(v)));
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

// ===== 模块拆分（2026-09-26，自原 4505 行单文件按层拆出；测试模块原名单独成文件）=====
// 词法/归一化层：引号感知切分/计数、逻辑行、换行折叠、多字节分隔符哨兵、
// 主流行剥离、引号可信度、glob 展开、文件读取（gzip）
mod lex;
// 构建管线：build_csv_mem_table 主编排
mod pipeline;
// 类型推断与提升：detect_* 采样检测 / apply_* schema 提升 / promote_* 批次重建
mod promote;
// 嗅探与列名规范：header/delimiter 嗅探、normalize_names、header completion
mod sniff;

pub use promote::parse_time_str_to_us;
pub use promote::TemporalKind;
pub use promote::DateFmt;
use lex::*;
use pipeline::*;
pub(crate) use pipeline::build_csv_mem_table;
use promote::*;
use sniff::*;

#[cfg(test)]
mod read_csv_fn_tests;
#[cfg(test)]
mod multi_file_order_tests;
#[cfg(all(test, feature = "sql-compat"))]
mod multibyte_delim_abac_probe;
#[cfg(all(test, feature = "sql-compat"))]
mod many_bytes_probe;
#[cfg(all(test, feature = "sql-compat"))]
mod readahead_order_probe;
#[cfg(test)]
mod sniffer_pure_tests;
#[cfg(test)]
mod read_csv_exec_r15f_tests;
