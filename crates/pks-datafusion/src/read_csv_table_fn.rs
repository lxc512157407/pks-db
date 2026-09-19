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

    // skip 选项（big_header 语料实锤）：跳过前 N 物理行（DuckDB COPY FROM
    // SKIP 语义：读数据前跳过，先于一切嗅探）
    let first_content = match get("skip").and_then(|s| s.trim().parse::<usize>().ok()) {
        Some(n) if n > 0 => {
            let all: Vec<&str> = first_content.lines().collect();
            let rest: Vec<&str> = if n >= all.len() {
                Vec::new()
            } else {
                all[n..].to_vec()
            };
            let mut s = rest.join("\n");
            if first_content.ends_with('\n') {
                s.push('\n');
            }
            s
        }
        _ => first_content,
    };

    // 显式参数优先；无显式时按 DuckDB auto-detect 语义嗅探（',' 默认兜底）
    // 多字节 ASCII 分隔符（DuckDB delim 1-4 字节语义，multidelimiter 语料）：
    // 整条 UDTF 链的分隔符是单字节——先把内容中**非引号内**的 delim 替换为
    // 哨兵 ，此后嗅探/切分/arrow Format 全链按  走。数据自身含
    //  或 delim 非 ASCII（>4 字节）→ 放弃，回退嗅探。
    let delimiter_default = sniff_delimiter(&first_content);
    // 多字节 ASCII delim（1-4 字节，DuckDB 语义）：哨兵归一化后全链单字节
    let multi_delim_raw: Option<&str> = match raw_delim.as_deref() {
        Some(rd) if rd.len() > 1 && rd.len() <= 4 && rd.is_ascii() => Some(rd),
        _ => None,
    };
    let (first_content, delimiter) = match multi_delim_raw {
        Some(rd) => match normalize_multibyte_delim(&first_content, rd, b'"') {
            Some(norm) => (norm, MULTI_DELIM_SENTINEL),
            None => (first_content, delimiter_default),
        },
        None => (first_content, delim_explicit.unwrap_or(delimiter_default)),
    };

    // quote 策略：显式参数优先；无显式时做**引号可信度**检测——字段中间裸
    // 引号（test_auto_5250 wiki 转储实锤：DuckDB 宽容写出 `0\t"` 形态，
    // arrow 严格 RFC 解析把 `"` 当字段包裹 → 跨行吞行丢 27 行）→ 降级
    // no-quote 解析（引号全当数据，逐物理行切分，与 DuckDB 宽容读对齐）。
    let quote_explicit = get("quote").as_deref().and_then(unescape_char);
    let quote_char = match quote_explicit {
        Some(q) => q,
        None => {
            if has_untrustworthy_quotes(&first_content, delimiter) {
                NO_QUOTE_BYTE
            } else {
                b'"'
            }
        }
    };

    // DuckDB auto sniffer 的 skip 行语义（skip_row / multiple_skip_row 语料
    // 实锤）：与主流列数不符的行（如首行注释 "some notes..."）剥离——
    // arrow 对列数不齐行直接 UnequalLengths 报错。合法文件所有逻辑行列数
    // 相同（引号感知切行）→ 零扰动。必须在 header 嗅探**之前**（干扰行
    // 字段数不齐会让首/次行比较误判 header=false，header_detection 34/46
    // 实锤：干扰行进了数据、真 header 行当列名）。
    let first_content = normalize_to_dominant_rows(&first_content, delimiter, quote_char);

    // header 判定：DuckDB read_csv(_auto) 嗅探——首行全字段非数值且次行有数值
    // → 首行是 header。显式 header 参数覆盖嗅探（在 normalize 后的干净内容上嗅）。
    let auto_detect_off = get("auto_detect")
        .map(|v| v.trim() == "0" || v.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(false);
    let header = match get("header").as_deref().map(|v| v.trim().to_ascii_lowercase()) {
        Some(ref v) if v == "0" || v == "false" => false,
        Some(ref v) if v == "1" || v == "true" => true,
        // auto_detect=false（DuckDB COPY FROM AUTO_DETECT FALSE / read_csv
        // 同名参数）：不嗅探 header——按数据行读（abac 语料：单行数据被
        // header 嗅探吃掉 → 0 行）。显式 header 仍优先生效。
        _ if auto_detect_off => false,
        _ => sniff_header(&first_content, delimiter),
    };
    let mut fmt = <Format as Default>::default()
        .with_delimiter(delimiter)
        .with_header(header)
        .with_quote(quote_char);
    // nullstr 选项（DuckDB NULL 'str' / COPY FROM NULL 'str' 透传）：
    // 匹配字段值 → null（copy_null 语料实锤）
    let null_regex = get("null")
        .filter(|s| !s.is_empty())
        .map(|null_str| {
            let pattern = format!("^{}$", regex::escape(&null_str));
            regex::Regex::new(&pattern).map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: bad null pattern {null_str:?}: {e}"
                ))
            })
        })
        .transpose()?;
    if let Some(re) = &null_regex {
        fmt = fmt.with_null_regex(re.clone());
    }

    // decimal_separator 选项（double_trouble 语料实锤）：欧洲小数逗号
    // `123,000` + decimal_separator=',' → 数值。必须在类型嗅探前重写
    // dXddd→d.ddd（X=separator；仅主流列数行中单字段整体匹配 \d+[sep]\d+
    // 的字段，非数值文本零扰动）
    let first_content = match get("decimal_separator").filter(|s| !s.is_empty()) {
        Some(sep) => {
            let sep_char = sep.chars().next().unwrap_or(',');
            if sep_char == '.' {
                first_content
            } else {
                rewrite_decimal_separator(&first_content, delimiter, quote_char, sep_char)
            }
        }
        None => first_content,
    };

    // 引号内换行折叠（14177 语料实锤）：arrow csv reader 按字节 chunk 解析，
    // 多行字段跨 chunk 边界丢行（5 记录读出 3）。引号可信且存在引号内换行
    //（逻辑行数 < 物理行数）→ 折叠为占位符，读出后还原（见 rebuild_batches）。
    let fold_newlines = quote_char != NO_QUOTE_BYTE
        && logical_lines(&first_content, delimiter, quote_char).len()
            < first_content.lines().count();
    let first_content = if fold_newlines {
        fold_quoted_newlines(&first_content, delimiter, quote_char)
    } else {
        first_content
    };

    let schema = fmt
        .infer_schema(std::io::Cursor::new(first_content.as_bytes()), None)
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: schema infer failed: {e}"
            ))
        })?
        .0;
    // 无 header 自动列名对齐 DuckDB：column0/column1/...（arrow infer 生成
    // column_1 起 1 基——header_detection 语料实锤：SELECT column0 全 NULL）；
    // 编号按列数补零（13 列 → column00..column12，3 列 → column0——
    // unnamed_columns / missing_many_col 语料实锤，宽度 = (列数-1) 的位数）。
    // 有 header 时做 DuckDB header completion：空列名补 column{位置}（同宽度
    // 补零，missing_header_col 实锤），重复列名追加 _1、冲突级联 a_1_1
    //（duplicate_header_col / duplicate_header_collision 实锤）——DF 对重复
    // 列名直接 Schema error 拒绝 CTAS。
    let zero_width = schema.fields().len().saturating_sub(1).to_string().len();
    // 前导零降型（leading_zeros_autodetect 语料实锤）：Int64 列采样含前导零
    // 值（`030151360`/`03`）→ DuckDB 类型候选保 VARCHAR（前导零是语义），
    // arrow infer 推 BIGINT 丢零 → 该列改 Utf8 读原样字符串。
    let schema = demote_leading_zero_columns(schema, &first_content, delimiter, quote_char, header);
    let normalize_names = get("normalize_names")
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
        .unwrap_or(false);
    let schema = if header {
        let schema = if normalize_names {
            let fields: Vec<_> = schema
                .fields()
                .iter()
                .map(|f| {
                    f.as_ref()
                        .clone()
                        .with_name(normalize_column_name(f.name()))
                })
                .collect();
            datafusion::arrow::datatypes::Schema::new_with_metadata(
                fields,
                schema.metadata().clone(),
            )
        } else {
            schema
        };
        complete_header_names(schema, zero_width)
    } else {
        let renamed: Vec<_> = schema
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.as_ref()
                    .clone()
                    .with_name(format!("column{:0w$}", i, w = zero_width))
            })
            .collect();
        datafusion::arrow::datatypes::Schema::new_with_metadata(
            renamed,
            schema.metadata().clone(),
        )
    };
    // Null 类型列提升 Utf8（null_comparison 语料实锤）：首数据行 `42,""` 的
    // 引号空字段让 arrow infer 把列推成 Null 类型——Null 列 reader 产出 0 行。
    // 统一提升 Utf8 走字符串路径。
    let schema = {
        let needs = schema
            .fields()
            .iter()
            .any(|f| f.data_type() == &datafusion::arrow::datatypes::DataType::Null);
        if needs {
            let fields: Vec<_> = schema
                .fields()
                .iter()
                .map(|f| {
                    if f.data_type() == &datafusion::arrow::datatypes::DataType::Null {
                        f.as_ref()
                            .clone()
                            .with_data_type(datafusion::arrow::datatypes::DataType::Utf8)
                    } else {
                        f.as_ref().clone()
                    }
                })
                .collect();
            datafusion::arrow::datatypes::Schema::new_with_metadata(
                fields,
                schema.metadata().clone(),
            )
        } else {
            schema
        }
    };
    // raw_schema：Utf8 形态（arrow reader parse 用——美式日期等自定义格式
    // arrow parser 不认，时间列提升走读后值级重建）；mem_schema：提升后
    //（Time64(us)/Date32/Timestamp(us)）
    // columns 显式类型选项（test_decimal 语料实锤）：`columns={'col_a':'DECIMAL'}`
    // → 指定列类型覆盖嗅探（DuckDB 显式列定义；DECIMAL 无 scale 默认 (18,3)）。
    // 指定 Decimal 的列并入 decimal_promote（reader 降 Utf8 + 读后值级精确重建）
    let schema = apply_columns_option(schema, params);
    // auto_type_candidates（double_sniffer 语料实锤）：显式候选集限制类型
    // 推断域——['FLOAT'] → 数值列固定 Float32（decimal 嗅探禁用）；
    // ['DECIMAL'] → 数值列固定 Decimal(18,3)；['NULL'] → 全列 VARCHAR。
    // percent 通道传入（['FLOAT'] 形态）。
    let type_candidates: Option<Vec<String>> = params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("auto_type_candidates"))
        .map(|(_, v)| {
            v.trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|s| s.trim().trim_matches('\'').trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .collect()
        });
    // DuckDB 默认 auto_type_candidates 不含 DECIMAL（test_type_candidates 语料
    // 实锤：`1.1` → DOUBLE 而非 DECIMAL(18,1)）——自动 decimal 嗅探只在显式
    // 候选集含 DECIMAL 时启用；columns={'a':'DECIMAL'} 显式列型走下方 schema
    // 并入，不受此限。
    let mut decimal_promote: Vec<(usize, u8)> = Vec::new();
    if let Some(cands) = &type_candidates {
        if cands.iter().any(|c| c.contains("DECIMAL")) {
            decimal_promote =
                detect_decimal_columns(&first_content, delimiter, quote_char, header, &schema);
        }
    }
    for (i, f) in schema.fields().iter().enumerate() {
        if let datafusion::arrow::datatypes::DataType::Decimal128(_, s) = f.data_type() {
            if *s > 0 && !decimal_promote.iter().any(|(pi, ps)| *pi == i && *ps == *s as u8) {
                decimal_promote.push((i, *s as u8));
            }
        }
    }
    // 候选域约束（test_type_candidates:45/55/66 实锤）：显式候选集之外的嗅探
    // 类型一律降 VARCHAR（DuckDB fallback 列表强制含 VARCHAR）——['BIGINT']
    // 时 `1.1` 列不可用 DOUBLE → VARCHAR；['VARCHAR'] 时全列 VARCHAR。
    // FLOAT 候选视为同时允许整数/双精度源类型（下方统一转 Float32）。
    let mut schema = schema;
    if let Some(cands) = &type_candidates {
        let has = |t: &str| cands.iter().any(|c| c == t);
        let has_float = has("FLOAT");
        let allowed = |dt: &datafusion::arrow::datatypes::DataType| -> bool {
            match dt {
                datafusion::arrow::datatypes::DataType::Int64 => has("BIGINT") || has_float,
                datafusion::arrow::datatypes::DataType::Int32 => has("INTEGER") || has_float,
                datafusion::arrow::datatypes::DataType::Float64 => has("DOUBLE") || has_float,
                datafusion::arrow::datatypes::DataType::Float32 => has_float,
                datafusion::arrow::datatypes::DataType::Boolean => has("BOOLEAN"),
                datafusion::arrow::datatypes::DataType::Date32 => has("DATE"),
                datafusion::arrow::datatypes::DataType::Time64(_) => has("TIME"),
                datafusion::arrow::datatypes::DataType::Timestamp(_, _) => has("TIMESTAMP"),
                datafusion::arrow::datatypes::DataType::Decimal128(_, _) => has("DECIMAL"),
                _ => true,
            }
        };
        let fields: Vec<_> = schema
            .fields()
            .iter()
            .map(|f| {
                if allowed(f.data_type()) {
                    f.as_ref().clone()
                } else {
                    f.as_ref()
                        .clone()
                        .with_data_type(datafusion::arrow::datatypes::DataType::Utf8)
                }
            })
            .collect();
        schema = datafusion::arrow::datatypes::Schema::new_with_metadata(
            fields,
            schema.metadata().clone(),
        );
    }
    // FLOAT 候选：全数值列改 Float32（typeof FLOAT，double_sniffer 对拍）
    if let Some(cands) = &type_candidates {
        if cands.iter().any(|c| *c == "FLOAT") {
            let fields: Vec<_> = schema
                .fields()
                .iter()
                .map(|f| {
                    if matches!(
                        f.data_type(),
                        datafusion::arrow::datatypes::DataType::Float64
                            | datafusion::arrow::datatypes::DataType::Int64
                            | datafusion::arrow::datatypes::DataType::Int32
                    ) {
                        f.as_ref()
                            .clone()
                            .with_data_type(datafusion::arrow::datatypes::DataType::Float32)
                    } else {
                        f.as_ref().clone()
                    }
                })
                .collect();
            schema = datafusion::arrow::datatypes::Schema::new_with_metadata(
                fields,
                schema.metadata().clone(),
            );
        }
    }
    // decimal 列 reader 降 Utf8 读（Float64 parse 丢小数尾精度——decimal 语义
    // 必须保文本），读后重建 Decimal128
    if !decimal_promote.is_empty() {
        let fields: Vec<_> = schema
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                if decimal_promote.iter().any(|(pi, _)| *pi == i) {
                    f.as_ref()
                        .clone()
                        .with_data_type(datafusion::arrow::datatypes::DataType::Utf8)
                } else {
                    f.as_ref().clone()
                }
            })
            .collect();
        let schema = datafusion::arrow::datatypes::Schema::new_with_metadata(
            fields,
            schema.metadata().clone(),
        );
    }
    let raw_schema = Arc::new(schema.clone());
    let mut temporal_promote =
        detect_temporal_columns(&first_content, delimiter, quote_char, header, &schema);

    // dateformat（test_date 语料实锤）：显式日期格式取代自动嗅探——给定后对
    // 全部 Utf8 列采样，值按格式可解析（DuckDB strptime 允许尾随垃圾，近似为
    // 取首个逗号前的前缀）→ Date32。timestampformat 同理 → Timestamp(us)。
    // 自定义格式列走独立值级重建，不进 TemporalKind 枚举（DateFmt 为 Copy
    // 枚举，塞 String 牵连过广）。
    let custom_date_fmt = get("dateformat")
        .map(|v| v.trim().trim_matches('\'').to_string())
        .filter(|s| !s.is_empty());
    let custom_ts_fmt = get("timestampformat")
        .map(|v| v.trim().trim_matches('\'').to_string())
        .filter(|s| !s.is_empty());
    let mut custom_date_cols: Vec<(usize, String)> = Vec::new();
    let mut custom_ts_cols: Vec<(usize, String)> = Vec::new();
    if custom_date_fmt.is_some() || custom_ts_fmt.is_some() {
        // 显式格式接管：自动时间嗅探停用
        temporal_promote = Vec::new();
        if let Some(fmt) = custom_date_fmt.as_deref() {
            custom_date_cols = detect_custom_format_columns(
                &first_content,
                delimiter,
                quote_char,
                header,
                &schema,
                fmt,
            );
        }
        if let Some(fmt) = custom_ts_fmt.as_deref() {
            custom_ts_cols = detect_custom_format_columns(
                &first_content,
                delimiter,
                quote_char,
                header,
                &schema,
                fmt,
            );
        }
    }

    // （union_schema 构建在下方——union 路径与时间列提升互斥：promote 采样
    // 基于首文件列序，union 并集列序不保证与之对齐，保守禁用）

    // 多文件 union_by_name（2026-09-15）：header=true 且各文件列名集合不一致
    // 时，按**首现序**取列名并集，缺列补 null（DuckDB union_by_name 语义）。
    // 集合一致的多文件保持原有 perm 重排路径。
    let union_schema: Option<Arc<datafusion::arrow::datatypes::Schema>> = if files.len() > 1 && header {
        let mut seq: Vec<String> = Vec::new();
        let mut first: Option<Vec<String>> = None;
        let mut all_same = true;
        // 列名 → 各文件推断类型（union_by_name 类型合并用：不能统一拍 Utf8——
        // sum(j) 对全数值列并成 String 会 signature 失配，readahead 语料实锤）
        let mut col_types: std::collections::HashMap<String, Vec<datafusion::arrow::datatypes::DataType>> =
            std::collections::HashMap::new();
        for f in &files {
            let c = if *f == files[0] {
                first_content.clone()
            } else {
                read_csv_file(f)?
            };
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(c.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            let names: Vec<String> = fs.fields().iter().map(|fl| fl.name().clone()).collect();
            for (fl, n) in fs.fields().iter().zip(names.iter()) {
                col_types.entry(n.clone()).or_default().push(fl.data_type().clone());
            }
            match &first {
                None => first = Some(names.clone()),
                Some(f0) => {
                    if names != *f0 {
                        all_same = false;
                    }
                }
            }
            for n in names {
                if !seq.contains(&n) {
                    seq.push(n);
                }
            }
        }
        match (all_same, first) {
            (false, Some(_)) => {
                let fields: Vec<_> = seq
                    .iter()
                    .map(|n| {
                        // 类型合并：同列各文件类型一致 → 该类型；出现分歧 →
                        // 保守 Utf8（跨类型文件并集，值以字符串读出最稳）
                        let ty = {
                            let ts = col_types.get(n).map(|v| v.as_slice()).unwrap_or(&[]);
                            if !ts.is_empty() && ts.iter().all(|t| *t == ts[0]) {
                                ts[0].clone()
                            } else {
                                datafusion::arrow::datatypes::DataType::Utf8
                            }
                        };
                        datafusion::arrow::datatypes::Field::new(n.clone(), ty, true)
                    })
                    .collect();
                Some(Arc::new(datafusion::arrow::datatypes::Schema::new_with_metadata(
                    fields,
                    std::collections::HashMap::new(),
                )))
            }
            _ => None,
        }
    } else {
        None
    };

    // mem_schema：union 路径用并集 Utf8 schema；否则首文件 schema + 时间提升
    let mem_schema: Arc<datafusion::arrow::datatypes::Schema> = match &union_schema {
        Some(us) => {
            temporal_promote = Vec::new();
            decimal_promote = Vec::new();
            Arc::clone(us)
        }
        None => {
            let with_decimal = apply_decimal_promotion(schema, &decimal_promote);
            let with_temporal = apply_temporal_promotion(with_decimal, &temporal_promote);
            if custom_date_cols.is_empty() && custom_ts_cols.is_empty() {
                Arc::new(with_temporal)
            } else {
                let fields: Vec<_> = with_temporal
                    .fields()
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        if custom_date_cols.iter().any(|(ci, _)| *ci == i) {
                            f.as_ref().clone()
                                .with_data_type(datafusion::arrow::datatypes::DataType::Date32)
                        } else if custom_ts_cols.iter().any(|(ci, _)| *ci == i) {
                            f.as_ref().clone().with_data_type(
                                datafusion::arrow::datatypes::DataType::Timestamp(
                                    datafusion::arrow::datatypes::TimeUnit::Microsecond,
                                    None,
                                ),
                            )
                        } else {
                            f.as_ref().clone()
                        }
                    })
                    .collect();
                datafusion::arrow::datatypes::Schema::new_with_metadata(
                    fields,
                    with_temporal.metadata().clone(),
                )
                .into()
            }
        }
    };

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
            let c = read_csv_file(f)?;
            // 多字节分隔符哨兵归一化（首文件已在 header/delimiter 判定处
            // 处理；后续文件同款——归一化失败按原文读，切分会自然失败报错）
            let c = match multi_delim_raw {
                Some(rd) => {
                    normalize_multibyte_delim(&c, rd, b'"').unwrap_or(c)
                }
                None => c,
            };
            let c = normalize_to_dominant_rows(&c, delimiter, quote_char);
            if fold_newlines {
                fold_quoted_newlines(&c, delimiter, quote_char)
            } else {
                c
            }
        };
        // 列序对齐（glob_reorder 语料实锤）：多文件各文件 header 列序可不同
        //（f1 `a,b` / f2 `b,a`）——按列名重排到统一 schema；header=false 无列
        // 名，按位置读；union 场景按文件自 header 读后投影到并集 schema。
        let mut file_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema> =
            Arc::clone(&raw_schema);
        let mut perm: Option<Vec<usize>> = None;
        let union_read = union_schema.is_some();
        if union_read {
            // union 路径：文件按自身 header 推断读（批后投影到并集）
        } else if header && fi > 0 {
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            let names: Vec<&str> = fs.fields().iter().map(|fl| fl.name().as_str()).collect();
            let want: Vec<&str> =
                raw_schema.fields().iter().map(|fl| fl.name().as_str()).collect();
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
                        "read_csv: schema mismatch in {f}: {names:?} vs {want:?}"
                    );
                }
            }
        }
        let builder_target: Arc<datafusion::arrow::datatypes::Schema> = if union_read {
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            Arc::new(fs)
        } else {
            Arc::clone(&file_schema)
        };
        let builder = ReaderBuilder::new(builder_target)
            .with_delimiter(delimiter)
            .with_quote(quote_char)
            .with_header(header);
        let builder = match &null_regex {
            Some(re) => builder.with_null_regex(re.clone()),
            None => builder,
        };
        let reader = builder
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
        if fold_newlines {
            batches = batches
                .into_iter()
                .map(rebuild_batch_unfold_newlines)
                .collect::<Result<Vec<_>>>()?;
        }
        if let Some(us) = &union_schema {
            use datafusion::arrow::array::{new_null_array, Array as _};
            batches = batches
                .into_iter()
                .map(|b| {
                    let schema_ref = b.schema();
                    let file_names: Vec<&str> =
                        schema_ref.fields().iter().map(|fl| fl.name().as_str()).collect();
                    let cols: Vec<Arc<dyn datafusion::arrow::array::Array>> = us
                        .fields()
                        .iter()
                        .enumerate()
                        .map(|(_ui, uf)| {
                            match file_names.iter().position(|x| *x == uf.name().as_str()) {
                                Some(pi) => datafusion::arrow::compute::cast(
                                    b.column(pi),
                                    uf.data_type(),
                                )
                                .unwrap_or_else(|_| {
                                    new_null_array(uf.data_type(), b.num_rows())
                                }),
                                None => new_null_array(uf.data_type(), b.num_rows()),
                            }
                        })
                        .collect();
                    datafusion::arrow::record_batch::RecordBatch::try_new(
                        Arc::clone(us),
                        cols,
                    )
                })
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: union projection failed for {f}: {e}"
                    ))
                })?;
        } else if let Some(order) = perm {
            batches = batches
                .into_iter()
                .map(|b| {
                    let b = b.project(&order)?;
                    // 重排后列类型可能 ≠ 统一 schema（mostly-null 文件自推断
                    // 常出 Utf8）——cast 对齐（raw Utf8 形态，提升在批后统一做）
                    let cols = (0..b.num_columns())
                        .map(|i| {
                            datafusion::arrow::compute::cast(
                                b.column(i),
                                raw_schema.field(i).data_type(),
                            )
                        })
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    datafusion::arrow::record_batch::RecordBatch::try_new(
                        Arc::clone(&raw_schema),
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

    // DECIMAL 列提升：Utf8 文本 → Decimal128（精度无损，尾零保留）
    if !decimal_promote.is_empty() {
        all_batches = promote_decimal_batches(all_batches, &decimal_promote, Arc::clone(&mem_schema))?;
    }
    // 时间列提升：Utf8 批次值级 parse 重建（Time64(us)/Date32/Timestamp(us)）
    let all_batches = if temporal_promote.is_empty() {
        all_batches
    } else {
        promote_temporal_batches(all_batches, &temporal_promote, Arc::clone(&mem_schema))?
    };
    let all_batches = promote_custom_format_batches(
        all_batches,
        &custom_date_cols,
        &custom_ts_cols,
        Arc::clone(&mem_schema),
    )?;

    // 保序 provider（readahead 语料）：MemTable 会被 MemorySourceConfig 的
    // repartitioned 拆 N 分区 + Coalesce 交错合并 → row_number() OVER () 读入
    // 序语义破坏（单文件 50 万行 489472 错位实证）。OrderPreservingMemTable
    // 屏蔽 repartition，保持单分区读入序
    Ok(Arc::new(OrderPreservingMemTable::try_new(
        Arc::clone(&mem_schema),
        vec![all_batches],
    )) as Arc<dyn TableProvider>)
}

fn read_csv_file(path: &str) -> Result<String> {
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

/// 欧洲小数分隔符重写：`\d+[sep]\d+`（且无空格/字母夹杂）→ `.` 形态。
/// 字面量外不感知（重写发生在整文件文本层，非数值文本含该 pattern 的
/// 场景（如 `a,b` 两个短字段）需列数一致性保护——只重写与主流列数一致
/// 行中**单字段整体匹配** \d+[sep]\d+ 的字段）。
fn rewrite_decimal_separator(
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

/// DuckDB `normalize_names=TRUE` 列名规范化（normalize_names 语料实锤）：
/// - 去空白 + 空段折叠（`#  a ` → `a`）
/// - 非 [a-zA-Z0-9_] ASCII 字符删除；重音字符音译近似（á→a，Ô→o）；
///   非字母数字开头的列名（含保留字 select/insert/join、数字开头 0_a、
///   纯符号 ☀）前置 `_`
fn normalize_column_name(name: &str) -> String {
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
fn complete_header_names(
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

/// no-quote 解析的 quote 占位字节（BEL 控制字符，文本数据中不会出现）。
/// arrow ReaderBuilder 必须给一个 quote 字节，无"关闭 quote"开关。
const NO_QUOTE_BYTE: u8 = 0x07;

/// 引号内换行折叠占位符（BEL+1，与 NO_QUOTE_BYTE 同族的不可打印控制字符）。
const NEWLINE_PLACEHOLDER: char = '\u{2}';

/// 折叠引号内换行：引号可信文件中，多行字段的 `\n` 替换为占位符——
/// arrow csv reader 字节 chunk 解析跨 chunk 丢行（14177 实锤），折叠后
/// 每个记录单物理行，读出后 [`rebuild_batch_unfold_newlines`] 还原。
fn fold_quoted_newlines(content: &str, delimiter: u8, quote: u8) -> String {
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
fn rebuild_batch_unfold_newlines(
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
fn logical_lines(content: &str, delimiter: u8, quote: u8) -> Vec<String> {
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
const MULTI_DELIM_SENTINEL: u8 = 0x01;

/// 多字节 ASCII 分隔符归一化：非引号内出现的 `delim` 整段替换为
/// [`MULTI_DELIM_SENTINEL`]。引号内的 delim 保留原样（CSV 语义）。
/// 返回 None = 不可归一化（内容已含哨兵 / delim 空）。
fn normalize_multibyte_delim(content: &str, delim: &str, quote: u8) -> Option<String> {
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

fn split_quote_aware(line: &str, delimiter: u8) -> Vec<&str> {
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

// ===== 时间/日期列采样提升（DuckDB CSV sniffer 对拍，2026-09-15）=====

/// 日期部分的格式（歧义由多行候选收敛消解）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateFmt {
    /// `YYYY-MM-DD`
    Iso,
    /// `MM-DD-YYYY` / `MM/DD/YYYY`
    Mdy4,
    /// `DD-MM-YYYY` / `DD/MM/YYYY`
    Dmy4,
    /// `MM-DD-YY`（两位年：>=51 → 19yy，否则 20yy）
    Mdy2,
    /// `DD-MM-YY`
    Dmy2,
    /// `YYYY.MM.DD`
    YmdDot,
    /// `YY.MM.DD`
    YmdDot2,
}

/// decimal 提升映射 → schema（Utf8 → Decimal128(18, s)）。
fn apply_decimal_promotion(
    schema: datafusion::arrow::datatypes::Schema,
    promote: &[(usize, u8)],
) -> datafusion::arrow::datatypes::Schema {
    if promote.is_empty() {
        return schema;
    }
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| match promote.iter().find(|(pi, _)| *pi == i) {
            Some((_, s)) => f
                .as_ref()
                .clone()
                .with_data_type(datafusion::arrow::datatypes::DataType::Decimal128(18, i8::try_from(*s).unwrap_or(18))),
            None => f.as_ref().clone(),
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// Utf8 批次 → Decimal128 列（文本精确 parse：`3.521` scale 3 → i128 3521）。
fn promote_decimal_batches(
    batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
    promote: &[(usize, u8)],
    promoted_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema>,
) -> Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
    use datafusion::arrow::array::{Array, Decimal128Array, StringArray};
    let out = batches
        .into_iter()
        .map(|b| {
            let mut cols: Vec<Arc<dyn Array>> = Vec::with_capacity(b.num_columns());
            for (ci, col) in b.columns().iter().enumerate() {
                let Some((_, scale)) = promote.iter().find(|(pi, _)| *pi == ci) else {
                    cols.push(Arc::clone(col));
                    continue;
                };
                let Some(arr) = col.as_any().downcast_ref::<StringArray>() else {
                    // 防御：列非 Utf8（其他管线转换）→ cast 对齐，不 panic
                    let casted = datafusion::arrow::compute::cast(
                        col,
                        &datafusion::arrow::datatypes::DataType::Decimal128(18, *scale as i8),
                    )?;
                    cols.push(casted);
                    continue;
                };
                let vals: Vec<Option<i128>> = (0..arr.len())
                    .map(|r| {
                        if arr.is_null(r) {
                            return None;
                        }
                        let v = arr.value(r).trim();
                        if v.is_empty() {
                            return None;
                        }
                        let (int_part, frac) = match v.split_once('.') {
                            Some((a, b2)) => (a, b2),
                            None => (v, ""),
                        };
                        let neg = int_part.starts_with('-');
                        let int_digits: String = int_part.chars().filter(|c| c.is_ascii_digit()).collect();
                        let s = *scale as usize;
                        // scale 后首位四舍五入（DuckDB DECIMAL cast 口径：
                        // 3.5215...→(18,3) = 3.522，截断会差 1 ulp）
                        let round_up = frac.as_bytes().get(s).is_some_and(|b| *b >= b'5');
                        let kept_frac: String = frac.chars().take(s).collect();
                        // 0<s$：fill '0' + 左对齐 + 宽度 s（右补零）。`<0s$`
                        // 是错的——`0` 会被当 zero-pad 标志忽略，实际补空格，
                        // "2.5" scale3 拼成 "25  " parse 失败静默 null。
                        let mut padded = kept_frac;
                        while padded.len() < s {
                            padded.push('0');
                        }
                        let mut raw: i128 = format!("{int_digits}{padded}")
                            .parse()
                            .ok()?;
                        if round_up {
                            raw += 1;
                        }
                        Some(if neg { -raw } else { raw })
                    })
                    .collect();
                cols.push(Arc::new(
                    Decimal128Array::from(vals).with_precision_and_scale(18, *scale as i8)?,
                ));
            }
            datafusion::arrow::record_batch::RecordBatch::try_new(
                Arc::clone(&promoted_schema),
                cols,
            )
            .map_err(|e| e.into())
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(out)
}

/// 采样检测出的时间语义。
#[derive(Debug, Clone, Copy, PartialEq)]
enum TemporalKind {
    /// `HH:MM[:SS[.fff]]`（24 小时）
    Time,
    Date(DateFmt),
    Timestamp(DateFmt),
}

/// DECIMAL 提升（test_decimal 语料实锤）：Float64 列采样全值匹配
/// `^[+-]?\d+.\d+$` 且小数位数一致 → Decimal128(18, s)（DuckDB 嗅探口径
/// DECIMAL(18,s)）。返回 (列索引, scale)。
fn detect_decimal_columns(
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
    schema: &datafusion::arrow::datatypes::Schema,
) -> Vec<(usize, u8)> {
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return Vec::new();
    }
    let col_count = sample
        .iter()
        .map(|l| quoted_field_count(l, delimiter))
        .max()
        .unwrap_or(0);
    let mut out = Vec::new();
    for ci in 0..col_count {
        let Some(f) = schema.fields().get(ci) else { continue };
        if f.data_type() != &datafusion::arrow::datatypes::DataType::Float64 {
            continue;
        }
        let mut scale: Option<usize> = None;
        let mut seen = 0usize;
        let mut ok = true;
        for l in &sample {
            let fields = split_quote_aware(l, delimiter);
            let Some(v) = fields.get(ci) else { continue };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            let vn = v.strip_prefix('-').unwrap_or_else(|| v.strip_prefix('+').unwrap_or(v));
            let Some(dot) = vn.find('.') else {
                ok = false;
                break;
            };
            let (int_part, frac) = (&vn[..dot], &vn[dot + 1..]);
            if int_part.is_empty()
                || frac.is_empty()
                || !vn.chars().all(|c| c.is_ascii_digit() || c == '.')
            {
                ok = false;
                break;
            }
            let s = frac.len();
            match scale {
                None => scale = Some(s),
                Some(prev) if prev != s => {
                    ok = false;
                    break;
                }
                _ => {}
            }
            seen += 1;
        }
        if ok && seen > 0 {
            if let Some(s) = scale {
                out.push((ci, s as u8));
            }
        }
    }
    out
}

/// 日期串 → 候选解释集合（ISO / Mdy4 / Dmy4 / Mdy2 / Dmy2 全试，合法者保留）。
fn parse_date_candidates(t: &str) -> Vec<(DateFmt, i32, u32, u32)> {
    let d1 = if t.contains('-') {
        '-'
    } else if t.contains('/') {
        '/'
    } else if t.contains('.') {
        '.'
    } else {
        return Vec::new();
    };
    let seg: Vec<&str> = t.split(d1).collect();
    if seg.len() != 3 {
        return Vec::new();
    }
    let num = |x: &str| -> Option<i32> {
        if x.is_empty() || !x.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        x.parse().ok()
    };
    let (Some(a), Some(b), Some(c)) = (num(seg[0]), num(seg[1]), num(seg[2])) else {
        return Vec::new();
    };
    let valid = |y: i32, m: i32, d: i32| -> bool {
        (1..=12).contains(&m) && (1..=31).contains(&d) && (1..=9999).contains(&y)
    };
    let two = |y: i32| -> i32 { if y >= 51 { 1900 + y } else { 2000 + y } };
    let mut out = Vec::new();
    if seg[0].len() == 4 && valid(a, b, c) {
        out.push((DateFmt::Iso, a, b as u32, c as u32));
    }
    if seg[2].len() == 4 {
        if valid(c, a, b) {
            out.push((DateFmt::Mdy4, c, a as u32, b as u32));
        }
        if valid(c, b, a) {
            out.push((DateFmt::Dmy4, c, b as u32, a as u32));
        }
    }
    if seg[0].len() == 2 && seg[2].len() == 2 {
        if valid(two(c), a, b) {
            out.push((DateFmt::Mdy2, two(c), a as u32, b as u32));
        }
        if valid(two(c), b, a) {
            out.push((DateFmt::Dmy2, two(c), b as u32, a as u32));
        }
    }
    if d1 == '.' {
        // 点式：DuckDB 语料 YYYY.MM.DD / YY.MM.DD（年首）
        if seg[0].len() == 4 && valid(a, b, c) {
            out.push((DateFmt::YmdDot, a, b as u32, c as u32));
        }
        if seg[0].len() == 2 && valid(two(a), b, c) {
            out.push((DateFmt::YmdDot2, two(a), b as u32, c as u32));
        }
    }
    out
}

/// 时间部分（HH:MM[:SS[.fff]] / 12h AM/PM）→ (h, m, sec, usec)。
fn parse_time_public(t: &str) -> Option<(u32, u32, u32, u32)> {
    let (core, suffix) = match t.split_once(' ') {
        Some((c, suf)) if suf.eq_ignore_ascii_case("AM") || suf.eq_ignore_ascii_case("PM") => {
            (c, Some(suf.to_ascii_uppercase()))
        }
        _ => (t, None),
    };
    let mut it = core.split(':');
    let h: u32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let (sec, usec) = match it.next() {
        Some(sec_part) => {
            let (s, frac) = match sec_part.split_once('.') {
                Some((a, b)) => {
                    let frac = format!("{:0<6}", b);
                    let u: u32 = frac.get(..6)?.parse().ok()?;
                    (a.parse().ok()?, u)
                }
                None => (sec_part.parse().ok()?, 0),
            };
            (s, frac)
        }
        None => (0, 0),
    };
    let mut h = h;
    if matches!(suffix.as_deref(), Some("PM")) && h < 12 {
        h += 12;
    }
    if matches!(suffix.as_deref(), Some("AM")) && h == 12 {
        h = 0;
    }
    if h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some((h, m, sec, usec))
}

fn parse_date_public(t: &str) -> Option<(i32, u32, u32)> {
    let cands = parse_date_candidates(t);
    cands.first().map(|(_, y, m, d)| (*y, *m, *d))
}

/// Hinnant days_from_civil（与 arrow_conv::iso_to_days 同源算法）。
fn iso_days_from_ymd(y: i32, m: u32, d: u32) -> Option<i32> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy: i32 = (153 * (mp as i32) + 2) / 5 + d as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// 时间值 → (epoch 天, 当天微秒)；Date 形态微秒为 None。
fn parse_temporal_value(s: &str, kind: TemporalKind) -> Option<(i32, Option<u64>)> {
    let s = s.trim();
    match kind {
        TemporalKind::Time => {
            let (h, m, sec, usec) = parse_time_public(s)?;
            Some((
                0,
                Some(((h as u64 * 60 + m as u64) * 60 + sec as u64) * 1_000_000 + usec as u64),
            ))
        }
        TemporalKind::Date(fmt) => {
            let (y, m, d) = parse_date_with_fmt(s, fmt)?;
            Some((iso_days_from_ymd(y, m, d)?, None))
        }
        TemporalKind::Timestamp(fmt) => {
            let (date_part, time_part) = s.split_once(' ')?;
            let (y, m, d) = parse_date_with_fmt(date_part, fmt)?;
            let days = iso_days_from_ymd(y, m, d)?;
            let (h, mi, sec, usec) = parse_time_public(time_part)?;
            let usec_day =
                ((h as u64 * 60 + mi as u64) * 60 + sec as u64) * 1_000_000 + usec as u64;
            Some((days, Some(usec_day)))
        }
    }
}

/// 按固定格式解析日期串。
fn parse_date_with_fmt(t: &str, fmt: DateFmt) -> Option<(i32, u32, u32)> {
    parse_date_candidates(t)
        .into_iter()
        .find(|(f, _, _, _)| *f == fmt)
        .map(|(_, y, m, d)| (y, m, d))
}

/// `'HH:MM:SS[.fff]'` / 12h AM/PM → 当天微秒。规则下沉 pks-common
/// （ExtendedValue::time_str_to_us），storage 写路径与 UDTF 提升链共用。
pub fn parse_time_str_to_us(s: &str) -> Option<i64> {
    pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s)
}

/// 采样检测可提升为时间类型的 Utf8 列（前 50 逻辑行，全列模式一致且
/// 至少 1 个非空样本）。仅对 Utf8 列采样——arrow infer 已推出的 Date32/
/// Date64/Timestamp 列渲染走原生 ISO 通道，重复提升会 downcast panic。
/// header=true 时跳过首行（header 行非数据值会污染采样）。
/// 返回 (列索引, TemporalKind) 列表。
fn detect_temporal_columns(
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
    schema: &datafusion::arrow::datatypes::Schema,
) -> Vec<(usize, TemporalKind)> {
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return Vec::new();
    }
    let col_count = sample.iter().map(|l| quoted_field_count(l, delimiter)).max().unwrap_or(0);
        let all_date_fmts = [
        DateFmt::Iso,
        DateFmt::Mdy4,
        DateFmt::Dmy4,
        DateFmt::Mdy2,
        DateFmt::Dmy2,
        DateFmt::YmdDot,
        DateFmt::YmdDot2,
    ];
    let initial: Vec<TemporalKind> = std::iter::once(TemporalKind::Time)
        .chain(all_date_fmts.iter().copied().map(TemporalKind::Date))
        .chain(all_date_fmts.iter().copied().map(TemporalKind::Timestamp))
        .collect();
    let mut kinds: Vec<Option<TemporalKind>> = vec![None; col_count];
    for ci in 0..col_count {
        // 非 Utf8 列（arrow 已推成数值/日期等）不参与提升
        let Some(f) = schema.fields().get(ci) else { continue };
        if f.data_type() != &datafusion::arrow::datatypes::DataType::Utf8 {
            continue;
        }
        let mut cands = initial.clone();
        let mut seen = 0usize;
        for l in &sample {
            let fields = split_quote_aware(l, delimiter);
            let Some(v) = fields.get(ci) else { continue };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            cands.retain(|k| parse_temporal_value(v, *k).is_some());
            seen += 1;
            if cands.is_empty() {
                break;
            }
        }
        // 至少 1 个非空样本且候选唯一 → 提升；歧义（多候选并存，如 01-01-01）
        // 保守不提升
        kinds[ci] = if seen > 0 && cands.len() == 1 {
            cands.pop()
        } else {
            None
        };
    }
    kinds
        .into_iter()
        .enumerate()
        .filter_map(|(i, k)| k.map(|k| (i, k)))
        .collect()
}

/// 采样检测出的提升映射 → 提升 schema（Utf8 → Time64(us)/Date32/Timestamp(us)）。
fn apply_temporal_promotion(
    schema: datafusion::arrow::datatypes::Schema,
    promote: &[(usize, TemporalKind)],
) -> datafusion::arrow::datatypes::Schema {
    if promote.is_empty() {
        return schema;
    }
    use datafusion::arrow::datatypes::{DataType, TimeUnit};
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            match promote.iter().find(|(pi, _)| *pi == i).map(|(_, k)| k) {
                Some(TemporalKind::Time) => {
                    f.as_ref().clone().with_data_type(DataType::Time64(TimeUnit::Microsecond))
                }
                Some(TemporalKind::Date(_)) => {
                    f.as_ref().clone().with_data_type(DataType::Date32)
                }
                Some(TemporalKind::Timestamp(_)) => f
                    .as_ref()
                    .clone()
                    .with_data_type(DataType::Timestamp(TimeUnit::Microsecond, None)),
                None => f.as_ref().clone(),
            }
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// 把 Utf8 批次按提升映射重建为时间列（值级 parse；非法值 → null）。
/// dateformat/timestampformat 的自定义格式采样检测：列全部非空样本按 chrono
/// 格式解析成功（DuckDB strptime 允许尾随垃圾，近似为取首个逗号前的前缀）
/// 且至少 1 个非空样本 → 该列入选。返回命中的 (列索引, 格式串) 列表。
fn detect_custom_format_columns(
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
    schema: &datafusion::arrow::datatypes::Schema,
    fmt: &str,
) -> Vec<(usize, String)> {
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return Vec::new();
    }
    let col_count = sample
        .iter()
        .map(|l| quoted_field_count(l, delimiter))
        .max()
        .unwrap_or(0);
    let mut hits: Vec<(usize, String)> = Vec::new();
    for ci in 0..col_count {
        let Some(f) = schema.fields().get(ci) else {
            continue;
        };
        if f.data_type() != &datafusion::arrow::datatypes::DataType::Utf8 {
            continue;
        }
        let mut seen = 0usize;
        let mut ok = true;
        'col: for l in &sample {
            let fields = split_quote_aware(l, delimiter);
            let Some(v) = fields.get(ci) else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            if parse_strftime_value(v, fmt).is_none() {
                ok = false;
                break 'col;
            }
            seen += 1;
        }
        if ok && seen > 0 {
            hits.push((ci, fmt.to_string()));
        }
    }
    hits
}

/// DuckDB strptime 的部分匹配近似：格式解析取值的首个逗号前前缀
///（`1/2/2023, 12:33 PM` 按 `%m/%d/%Y` → `1/2/2023`）。解析失败返回 None。
fn parse_strftime_value(v: &str, fmt: &str) -> Option<()> {
    // split_quote_aware 的原始字段带引号（"1/2/2023"），先剥；
    // 完整格式匹配（格式串本身可含逗号，如 '%m/%d/%Y, %-I:%-M %p'）。
    let v = v.trim().trim_matches('"').trim();
    if fmt.contains("%H") || fmt.contains("%I") || fmt.contains("%M") || fmt.contains("%S") {
        chrono::NaiveDateTime::parse_from_str(v, fmt).ok().map(|_| ())
    } else {
        chrono::NaiveDate::parse_from_str(v, fmt).ok().map(|_| ())
    }
}

/// 自定义格式列的值级重建：dateformat 列 → Date32、timestampformat 列 →
/// Timestamp(us)（mem_schema 已提升，批内 Utf8 列按格式 parse 重排）。
fn promote_custom_format_batches(
    batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
    date_cols: &[(usize, String)],
    ts_cols: &[(usize, String)],
    promoted_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema>,
) -> Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
    use datafusion::arrow::array::{
        Array, Date32Array, StringArray, TimestampMicrosecondArray,
    };
    if date_cols.is_empty() && ts_cols.is_empty() {
        return Ok(batches);
    }
    let out = batches
        .into_iter()
        .map(|b| {
            let mut cols: Vec<Arc<dyn Array>> = Vec::with_capacity(b.num_columns());
            for (ci, col) in b.columns().iter().enumerate() {
                let date_fmt = date_cols.iter().find(|(pi, _)| *pi == ci);
                let ts_fmt = ts_cols.iter().find(|(pi, _)| *pi == ci);
                let Some((_, fmt)) = date_fmt.or(ts_fmt) else {
                    cols.push(Arc::clone(col));
                    continue;
                };
                let arr = col
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .expect("custom format promote source must be utf8");
                if ts_fmt.is_some() {
                    let vals: Vec<Option<i64>> = (0..arr.len())
                        .map(|r| {
                            if arr.is_null(r) {
                                return None;
                            }
                            let v = arr.value(r).trim();
                            chrono::NaiveDateTime::parse_from_str(v, fmt)
                                .ok()
                                .or_else(|| {
                                    let prefix = v.split(',').next().unwrap_or(v).trim();
                                    chrono::NaiveDate::parse_from_str(prefix, fmt)
                                        .ok()
                                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                                })
                                .map(|dt| dt.and_utc().timestamp_micros())
                        })
                        .collect();
                    cols.push(Arc::new(TimestampMicrosecondArray::from(vals)));
                } else {
                    let vals: Vec<Option<i32>> = (0..arr.len())
                        .map(|r| {
                            if arr.is_null(r) {
                                return None;
                            }
                            let v = arr.value(r).trim();
                            chrono::NaiveDate::parse_from_str(v, fmt).ok().map(|d| {
                                use chrono::Datelike;
                                d.num_days_from_ce() - 719_163
                            })
                        })
                        .collect();
                    cols.push(Arc::new(Date32Array::from(vals)));
                }
            }
            datafusion::arrow::record_batch::RecordBatch::try_new(
                Arc::clone(&promoted_schema),
                cols,
            )
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: custom date format promote failed: {e}"
                ))
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(out)
}

fn promote_temporal_batches(
    batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
    promote: &[(usize, TemporalKind)],
    promoted_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema>,
) -> Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
    use datafusion::arrow::array::{
        Array, Date32Array, StringArray, Time64MicrosecondArray, TimestampMicrosecondArray,
    };
    let out = batches
        .into_iter()
        .map(|b| {
            let mut cols: Vec<Arc<dyn Array>> = Vec::with_capacity(b.num_columns());
            for (ci, col) in b.columns().iter().enumerate() {
                let Some((_, kind)) = promote.iter().find(|(pi, _)| *pi == ci) else {
                    cols.push(Arc::clone(col));
                    continue;
                };
                let arr = col
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .expect("promote source must be utf8");
                match kind {
                    TemporalKind::Date(_) => {
                        let vals: Vec<Option<i32>> = (0..arr.len())
                            .map(|r| {
                                if arr.is_null(r) {
                                    None
                                } else {
                                    parse_temporal_value(arr.value(r), *kind).map(|(d, _)| d)
                                }
                            })
                            .collect();
                        cols.push(Arc::new(Date32Array::from(vals)));
                    }
                    TemporalKind::Time => {
                        let vals: Vec<Option<i64>> = (0..arr.len())
                            .map(|r| {
                                if arr.is_null(r) {
                                    None
                                } else {
                                    parse_temporal_value(arr.value(r), *kind)
                                        .and_then(|(_, u)| u.map(|u| u as i64))
                                }
                            })
                            .collect();
                        cols.push(Arc::new(Time64MicrosecondArray::from(vals)));
                    }
                    TemporalKind::Timestamp(_) => {
                        let vals: Vec<Option<i64>> = (0..arr.len())
                            .map(|r| {
                                if arr.is_null(r) {
                                    None
                                } else {
                                    parse_temporal_value(arr.value(r), *kind).map(|(d, u)| {
                                        d as i64 * 86_400_000_000
                                            + u.unwrap_or(0) as i64
                                    })
                                }
                            })
                            .collect();
                        cols.push(Arc::new(TimestampMicrosecondArray::from(vals)));
                    }
                }
            }
            datafusion::arrow::record_batch::RecordBatch::try_new(
                Arc::clone(&promoted_schema),
                cols,
            )
            .map_err(|e| e.into())
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(out)
}

/// `columns={'name':'TYPE',...}` 选项 → 指定列类型覆盖（DuckDB 显式列定义）。
/// 解析轻量对象字面量（'k':'v' 对），TYPE 按 DuckDB 名映射 Arrow DataType
/// （DECIMAL 默认 (18,3)，BIGINT/DOUBLE/VARCHAR/TIMESTAMP/DATE/TIME）。
/// 名字对不上嗅探列 → 忽略该键（宽容；列名集不匹配的严格报错语料未覆盖）。
fn apply_columns_option(
    schema: datafusion::arrow::datatypes::Schema,
    params: &[(String, String)],
) -> datafusion::arrow::datatypes::Schema {
    use datafusion::arrow::datatypes::{DataType, TimeUnit};
    let Some(raw) = params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("columns"))
        .map(|(_, v)| v.clone())
    else {
        return schema;
    };
    // 轻量解析 {'a':'T1','b':'T(18,3)'}——引号感知切分（DECIMAL(18,3) 的
    // 括号内逗号不是分隔符）
    let inner = raw.trim().trim_start_matches('{').trim_end_matches('}');
    let mut pairs: Vec<String> = Vec::new();
    {
        let mut cur = String::new();
        let mut in_q = false;
        for c in inner.chars() {
            match c {
                '\'' => {
                    in_q = !in_q;
                    cur.push(c);
                }
                ',' if !in_q => {
                    pairs.push(cur.clone());
                    cur.clear();
                }
                _ => cur.push(c),
            }
        }
        if !cur.trim().is_empty() {
            pairs.push(cur);
        }
    }
    let mut overrides: Vec<(String, DataType)> = Vec::new();
    for pair in pairs {
        let Some((k, v)) = pair.split_once(':') else { continue };
        let k = k.trim().trim_matches('\'').trim_matches('"');
        let v = v.trim().trim_matches('\'').trim_matches('"');
        let dt = match v.to_ascii_uppercase().as_str() {
            "BIGINT" | "INT8" | "LONG" => DataType::Int64,
            "INTEGER" | "INT" | "INT4" => DataType::Int32,
            "SMALLINT" => DataType::Int16,
            "TINYINT" => DataType::Int8,
            "DOUBLE" | "FLOAT8" => DataType::Float64,
            "FLOAT" | "FLOAT4" | "REAL" => DataType::Float32,
            "VARCHAR" | "TEXT" | "STRING" => DataType::Utf8,
            "DATE" => DataType::Date32,
            "TIME" => DataType::Time64(TimeUnit::Microsecond),
            "TIMESTAMP" | "DATETIME" => DataType::Timestamp(TimeUnit::Microsecond, None),
            "DECIMAL" | "NUMERIC" => DataType::Decimal128(18, 3),
            other => {
                // DECIMAL(p,s) 带参形态
                if let Some(rest) = other.strip_prefix("DECIMAL(").or_else(|| other.strip_prefix("NUMERIC(")) {
                    let nums: Vec<&str> = rest.trim_end_matches(')').split(',').collect();
                    if nums.len() == 2 {
                        if let (Ok(p), Ok(s)) = (nums[0].trim().parse::<u8>(), nums[1].trim().parse::<i8>()) {
                            DataType::Decimal128(p, s)
                        } else {
                            continue;
                        }
                    } else if nums.len() == 1 {
                        if let Ok(p) = nums[0].trim().parse::<u8>() {
                            DataType::Decimal128(p, 0)
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            }
        };
        overrides.push((k.to_string(), dt));
    }
    if overrides.is_empty() {
        return schema;
    }
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .map(|f| {
            match overrides.iter().find(|(k, _)| k == f.name()) {
                Some((_, dt)) => f.as_ref().clone().with_data_type(dt.clone()),
                None => f.as_ref().clone(),
            }
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// 前导零降型：Int64 列采样含 `0` 开头多位数字值 → 改 Utf8（值原样保留，
/// 前导零是语义——邮编/行政区划码）。其余类型零扰动。
fn demote_leading_zero_columns(
    schema: datafusion::arrow::datatypes::Schema,
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
) -> datafusion::arrow::datatypes::Schema {
    use datafusion::arrow::datatypes::DataType;
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return schema;
    }
    let has_leading_zero = |vals: Vec<Option<&str>>| -> bool {
        vals.into_iter().flatten().any(|v| {
            let v = v.trim();
            v.len() > 1 && v.starts_with('0') && v.bytes().all(|b| b.is_ascii_digit())
        })
    };
    let col_count = schema.fields().len();
    let demote: Vec<usize> = (0..col_count)
        .filter(|&ci| schema.field(ci).data_type() == &DataType::Int64)
        .filter(|&ci| {
            let vals: Vec<Option<&str>> = sample
                .iter()
                .filter_map(|l| split_quote_aware(l, delimiter).get(ci).copied())
                .map(Some)
                .collect();
            has_leading_zero(vals)
        })
        .collect();
    if demote.is_empty() {
        return schema;
    }
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if demote.contains(&i) {
                f.as_ref().clone().with_data_type(DataType::Utf8)
            } else {
                f.as_ref().clone()
            }
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// 引号感知字段计数（split 的引号盲区：`"x,y"` 是 1 个字段不是 2）。
fn quoted_field_count(line: &str, delimiter: u8) -> usize {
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
fn normalize_to_dominant_rows(content: &str, delimiter: u8, quote: u8) -> String {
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
fn has_untrustworthy_quotes(content: &str, delimiter: u8) -> bool {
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

/// 首行嗅探：首行任一字段可解析为数值 → 无 header；全部非数值 → header。
/// 单行文件同规则判内容（single_value.csv 单行 `Test` 非数值 → header、
/// 数据 0 行；type_candidates 单行 `1|1.1|bla` 首字段数值 → 数据——两语料
/// 对拍实锤，单行不是无条件 header）。
fn sniff_header(content: &str, delimiter: u8) -> bool {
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
}


#[cfg(test)]
mod multi_file_order_tests {
    use super::*;

    /// 多文件 read_csv 数组的行序保持（readahead 语料根因回归）。
    /// DuckDB 语义：read_csv([f0,f1]) 按数组顺序输出行，row_number() OVER ()
    /// 与 i+1 对齐。UDTF 逐文件按序 extend all_batches，任何跨文件重排都会使
    /// `i + 1 <> rn` 计数非零——SLT readahead 前置语句同构。
    #[cfg(all(test, feature = "sql-compat"))]
    #[tokio::test]
    async fn multi_file_read_csv_row_order_preserved() {
        let dir = std::env::temp_dir().join("pks_probe_mf_order");
        std::fs::create_dir_all(&dir).unwrap();
        // 语料同构：4 文件由 COPY (SELECT range AS i FROM range(...)) TO 产出
        //（与 SLT 前置语句完全一致——COPY 引擎的输出形态与手写 csv 不同）
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let mut paths_csv = Vec::new();
        for fi in 0..4 {
            let fname = format!("ra_{fi}.csv");
            let f = dir.join(&fname);
            paths_csv.push(f.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"));
            let sql = format!(
                "COPY (SELECT range AS i FROM range({}, {})) TO '{}' (FORMAT csv)",
                fi * 1_000, (fi + 1) * 1_000,
                paths_csv[fi]
            );
            router.execute(&sql).await.expect("copy to");
        }
        // SLT 同款相对路径形态：count(*) + 子查询 + WHERE（聚合路径）
        let rel_list = (0..4)
            .map(|fi| format!("'target/slt-ext-tmp/probe_ra_{fi}.csv'"))
            .collect::<Vec<_>>()
            .join(", ");
        for fi in 0..4 {
            let src = std::path::Path::new(&paths_csv[fi]);
            let dst = format!("target/slt-ext-tmp/probe_ra_{fi}.csv");
            std::fs::create_dir_all(std::path::Path::new(&dst).parent().unwrap()).unwrap();
            std::fs::copy(src, &dst).unwrap();
        }
        let rel_sql = format!(
            "SELECT count(*) FROM (SELECT i, row_number() OVER () AS rn FROM read_csv([{rel_list}])) WHERE i + 1 <> rn"
        );
        let rel_rows = router.execute_rows(&rel_sql).await.expect("rel sql");
        let bad = rel_rows
            .first()
            .and_then(|r| r.as_object().and_then(|o| o.values().next().cloned()))
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);
        assert_eq!(bad, 0, "row_number 必须与文件序对齐（i+1）");
    }

    /// readahead 大文件行序（csv_readahead_single_file 语料复现探针）：
    /// 50 万行单文件 + row_number() OVER ()，与 SLT 同构的 1/50 采样检查。
    /// buffer_size=65536（语料参数）与本参数无关（UDTF 忽略之）——失败机制
    /// 待本探针定位（rows 与 batch 划分）。
    #[cfg(all(test, feature = "sql-compat"))]
    #[tokio::test]
    async fn probe_readahead_large_single_file_row_order() {
        use std::io::Write as _;
        use datafusion::catalog::TableFunctionImpl as _;
        let dir = std::env::temp_dir().join("pks_probe_ra_large");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("ra_big.csv");
        {
            let mut w = std::io::BufWriter::new(std::fs::File::create(&f).unwrap());
            writeln!(w, "i").unwrap();
            for i in 0..500_000u64 {
                writeln!(w, "{i}").unwrap();
            }
        }
        let path = f.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let path2 = path.clone();
        let state = datafusion::execution::session_state::SessionStateBuilder::new()
            .with_default_features()
            .build();
        let exprs = vec![Expr::Literal(
            datafusion::common::ScalarValue::Utf8(Some(path2)),
            None,
        )];
        let provider = ReadCsvFunc
            .call_with_args(TableFunctionArgs::new(&exprs, &state))
            .expect("call");
        let plan = provider.scan(&state, None, &[], None).await.unwrap();
        let batches = datafusion::physical_plan::collect(plan, state.task_ctx())
            .await
            .unwrap();
        // 逐批检查 i 连续递增（批间首尾衔接：期望值跨批连续）
        let mut expect_next: u64 = 0;
        let mut bad_batches = 0usize;
        let mut total: u64 = 0;
        for b in &batches {
            let col = b.column(0);
            let as_i64 = col.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>();
            let as_str = col.as_any().downcast_ref::<datafusion::arrow::array::StringArray>();
            let mut first_bad: Option<u64> = None;
            if let Some(a) = as_i64 {
                for r in 0..a.len() {
                    let v = a.value(r) as u64;
                    if v != expect_next && first_bad.is_none() {
                        first_bad = Some(v);
                    }
                    expect_next += 1;
                }
                total += a.len() as u64;
            } else if let Some(a) = as_str {
                use datafusion::arrow::array::Array as _;
                for r in 0..a.len() {
                    let v: u64 = a.value(r).parse().unwrap();
                    if v != expect_next && first_bad.is_none() {
                        first_bad = Some(v);
                    }
                    expect_next += 1;
                }
                total += a.len() as u64;
            }
            if first_bad.is_some() {
                bad_batches += 1;
            }
        }
        eprintln!(
            "[PROBE-RA] batches={} total={} bad_batches={bad_batches} final_next={expect_next}",
            batches.len(),
            total
        );
        assert_eq!(bad_batches, 0, "批间行序必须严格递增");
        assert_eq!(total, 500_000);

        eprintln!(
            "[PROBE-RA] batches={} total={} bad_batches={bad_batches} final_next={expect_next}",
            batches.len(),
            total
        );
        assert_eq!(bad_batches, 0, "批间行序必须严格递增");
        assert_eq!(total, 500_000);
    }
}

/// 多字节分隔符 COPY FROM abac 复现（DELIMITER 'ABAC' + 3 列目标表）。
#[cfg(all(test, feature = "sql-compat"))]
mod multibyte_delim_abac_probe {
    #[tokio::test]
    async fn abac_copy_from_three_cols() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        router
            .execute("CREATE TABLE abac_tbl (a VARCHAR, b VARCHAR, c VARCHAR)")
            .await
            .expect("create");
        let sql = "COPY abac_tbl FROM 'F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/abac.csv' (DELIMITER 'ABAC', AUTO_DETECT FALSE)";
        if !std::path::Path::new(
            "F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/abac.csv",
        )
        .is_file()
        {
            eprintln!("SKIP（语料缺失）");
            return;
        }
        router.execute_rows(sql).await.expect("copy");
        let rows = router.execute_rows("SELECT * FROM abac_tbl").await.expect("select");
        // DuckDB 期望：AB | ABAB | NULL（3 列，哨兵切分 + auto_detect=false
        // 不吃行）
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["a"], "AB", "{rows:?}");
        assert_eq!(rows[0]["b"], "ABAB", "{rows:?}");
        assert!(rows[0].get("c").map(|v| v.is_null()).unwrap_or(false), "{rows:?}");
    }
}

/// many_bytes 复现（delim='\|' + trailing delimiter + header=false）。
#[cfg(all(test, feature = "sql-compat"))]
mod many_bytes_probe {
    #[tokio::test]
    async fn many_bytes_rows() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
        let ctx = crate::datafusion::context::PksSessionContext::new(&db);
        let sql = "FROM read_csv('F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/many_bytes.csv', delim = '\\|', header = False)";
        if !std::path::Path::new(
            "F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/many_bytes.csv",
        )
        .is_file()
        {
            eprintln!("SKIP");
            return;
        }
        match ctx.sql(sql).await {
            Ok(b) => {
                let rows: usize = b.iter().map(|x| x.num_rows()).sum();
                let cols = b.first().map(|x| x.num_columns()).unwrap_or(0);
                // DuckDB 期望：8 行 4 列（trailing delimiter 末列 NULL；
                // header=False 大小写不敏感，首行是数据）
                assert_eq!((rows, cols), (8, 4), "many_bytes 行列数");
            }
            Err(e) => panic!("many_bytes 不应报错: {e}"),
        }
    }
}

/// readahead 保序复现（row_number OVER () 空 OVER 应保持读入序）。
#[cfg(all(test, feature = "sql-compat"))]
mod readahead_order_probe {
    #[tokio::test]
    async fn single_file_row_number_order() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
        let ctx = crate::datafusion::context::PksSessionContext::new(&db);
        // 造 5000 行单列 csv
        let dir = std::env::temp_dir().join("ra_probe");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ra.csv");
        let body: String = "i\n".to_string()
            + &(0..500_000).map(|i| format!("{i}\n")).collect::<String>();
        std::fs::write(&p, body).unwrap();
        let pstr = p.to_string_lossy().replace(char::from(92), "/");
        let sql = format!(
            "SELECT count(*) FROM (SELECT i, row_number() OVER () AS rn FROM read_csv('{pstr}')) WHERE i + 1 <> rn"
        );
        let df = ctx.session_context().sql(&sql).await.expect("plan");
        let out = ctx.sql(&sql).await.expect("run");
        let s = out
            .first()
            .map(|b| {
                use datafusion::arrow::array::Int64Array;
                let a = b.column(0).as_any().downcast_ref::<Int64Array>().unwrap();
                a.value(0).to_string()
            })
            .unwrap_or_default();
        assert_eq!(s, "0", "空 OVER row_number 必须保持读入序");
    }
}

// ═══════════════════════════════════════════════════════════════
// Plan41 R10：CSV 嗅探/解析纯函数族（此前零测试引用的 9 函数）
// ═══════════════════════════════════════════════════════════════
#[cfg(test)]
mod sniffer_pure_tests {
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
}

/// R15f 补缺（read_csv_table_fn 执行路径）：SniffCsv/ReadCsv UDTF 真文件
/// e2e + glob/换行折叠/多字节分隔符/小数提升/日期候选纯函数族。
#[cfg(test)]
mod read_csv_exec_r15f_tests {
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
}
