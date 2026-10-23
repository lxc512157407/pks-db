//! COPY 子协议（plan64 切片 1）：`COPY ... FROM STDIN` 流式导入（text / CSV）。
//!
//! ## 链路（全部复用既有基建，零帧循环改动）
//!
//! 1. `do_query` 前置 `try_copy_gateway` 识别 COPY 语句 → 构造每连接会话并返回
//!    `Response::CopyIn`——pgwire 0.40 框架自动发 `CopyInResponse` 并把连接切到
//!    CopyInProgress 态（`api/query.rs:136`）；
//! 2. 客户端的 `CopyData` 帧由框架路由到 [`PksCopyHandler::on_copy_data`]——
//!    增量字节状态机解析记录（text：`\t` 分隔 + 反斜杠转义 + `\N` NULL；
//!    CSV：引号 / 双写引号 / 引号内嵌换行 / 自定义定界符），每 10_000 行一批
//!    走 executor 既有 `BulkInsert`（对齐 insert_main.rs `MAX_BULK_INSERT_ROWS`
//!    行门），行值按 `EntityDef` 的 `FieldType` 强转（与 SQL INSERT 字面量同语义）；
//! 3. `on_copy_done` 冲残余批次后**自己发** `CommandComplete("COPY n")`
//!    （框架对 CopyIn 只补 ReadyForQuery，不代发 CommandComplete）。
//!
//! ## 原子性
//!
//! 自动提交态下整条 COPY 包一层**隐式事务**（Begin/Commit/Rollback，请求形态与
//! `route.rs:1127` B-8 同款）——中途任何批次失败整条回滚（PG 语义：COPY 是单条
//! 语句级原子）。显式事务内直接挂 router 现有 `active_txn`（列里已注入
//! `transaction_id`），COMMIT/ROLLBACK 由客户端自决。
//!
//! ## 诚实边界（MVP）
//!
//! - `BINARY` 格式、服务器端 `FILE`/`PROGRAM` 目标：拒绝（0A000）；
//! - `BYTES` / `STRUCT` / `INTERVAL` 列：拒绝（值域转换未实现）；
//! - 含 `GENERATED ALWAYS` 列的表：拒绝（回填目录在 router 内层且是 crate 私有，
//!   跨层回填留后续切片；与 pgwire INSERT 现状同边界）；
//! - `FORCE_QUOTE` / `FORCE_NOT_NULL` / `FORCE_NULL` / `FREEZE`：拒绝（fail-closed，
//!   不静默改变 NULL 语义）；
//! - 连接在 COPY 中途断开：会话随连接销毁，隐式事务的未提交工作集由 executor
//!   生命周期清理（与 G-17「连接断开未提交工作集」同边界）。
//!
//! `COPY ... TO STDOUT`（切片 2）：Table / Query 源 → `copy_out_response`
//! 执行源查询并逐行渲染 text/CSV 帧，`Response::CopyOut` 交框架流式发送。

use std::sync::Mutex;

use bytes::Bytes;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::RecordBatch;
use futures::sink::{Sink, SinkExt};
use pgwire::api::copy::CopyHandler;
use pgwire::api::results::CopyResponse;
use pgwire::api::ClientInfo;
use pgwire::messages::copy::{CopyData, CopyDone, CopyFail};
use pgwire::messages::PgWireBackendMessage;
use serde_json::Value;
use sqlparser::ast::{
    CopyLegacyCsvOption, CopyLegacyOption, CopyOption, CopySource, CopyTarget, Ident,
    ObjectName, ObjectNamePart, Statement,
};

use super::*;
use crate::engine::protocol::{DsqpOperation, DsqpRequest};
use crate::pgwire::encode::value_to_text;
use crate::sql_compat::parser::parse_sql;
use pks_datafusion::entity::{EntityDef, FieldType};

/// 每连接 COPY IN 会话槽。`CopyHandler` 与 query handler 是两个独立对象，
/// 靠本槽传递「语句阶段建的会话 → 数据帧阶段消费的会话」。
pub(crate) type CopySlot = Mutex<Option<CopyInSession>>;

pub(crate) fn new_copy_slot() -> Arc<CopySlot> {
    Arc::new(Mutex::new(None))
}

/// 单批行数上限：对齐 executor `insert_main.rs` 的 `MAX_BULK_INSERT_ROWS`（10_000）。
const FLUSH_ROWS: usize = 10_000;
/// 单条记录缓冲上限（无换行的恶意流防护）。
const MAX_LINE_BUFFER: usize = 64 * 1024 * 1024;

// ─────────────────────────────────────────────────────────────────────────────
// 选项（sqlparser AST → 内部表示）
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyFormat {
    Text,
    Csv,
}

#[derive(Debug, Clone)]
struct CopyOpts {
    format: CopyFormat,
    delimiter: u8,
    null_string: String,
    header: bool,
    quote: u8,
    escape: u8,
}

impl Default for CopyOpts {
    fn default() -> Self {
        // PG 默认 FORMAT text：\t 分隔、\N 为 NULL；quote/escape 仅 CSV 生效。
        Self {
            format: CopyFormat::Text,
            delimiter: b'\t',
            null_string: "\\N".into(),
            header: false,
            quote: b'"',
            escape: b'"',
        }
    }
}

fn copy_err(message: impl Into<String>) -> PgWireError {
    user_error("22P04", message)
}

fn invalid_text(column: &str, text: &str, ty: &str) -> PgWireError {
    user_error(
        "22P02",
        format!("COPY {column}: invalid input syntax for type {ty}: \"{text}\""),
    )
}

fn single_byte(c: char, what: &str) -> PgWireResult<u8> {
    if c.is_ascii() {
        Ok(c as u8)
    } else {
        Err(user_error(
            SQLSTATE_SYNTAX,
            format!("COPY {what} must be a single one-byte character"),
        ))
    }
}

fn apply_format(opts: &mut CopyOpts, name: &str) -> PgWireResult<()> {
    match name.to_ascii_lowercase().as_str() {
        "text" | "plain" => {
            opts.format = CopyFormat::Text;
            opts.delimiter = b'\t';
            opts.null_string = "\\N".into();
            Ok(())
        }
        "csv" => {
            opts.format = CopyFormat::Csv;
            opts.delimiter = b',';
            opts.null_string = String::new();
            Ok(())
        }
        "binary" => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "COPY BINARY format is not supported (use text or CSV)",
        )),
        other => Err(user_error(
            SQLSTATE_SYNTAX,
            format!("unrecognized COPY format \"{other}\""),
        )),
    }
}

/// AST 选项 → [`CopyOpts`]。`dialect` 面（legacy `WITH CSV HEADER`）同口径。
fn build_copy_opts(
    options: &[CopyOption],
    legacy_options: &[CopyLegacyOption],
) -> PgWireResult<CopyOpts> {
    let mut opts = CopyOpts::default();
    let mut quote_set = false;
    let mut escape_set = false;
    for opt in options {
        apply_copy_option(&mut opts, opt, &mut quote_set, &mut escape_set)?;
    }
    for opt in legacy_options {
        apply_legacy_option(&mut opts, opt)?;
    }
    if opts.format == CopyFormat::Text && (quote_set || escape_set) {
        return Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "COPY QUOTE / ESCAPE are only valid with CSV format",
        ));
    }
    if opts.header && opts.format == CopyFormat::Text {
        return Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "COPY HEADER is only valid with CSV format",
        ));
    }
    Ok(opts)
}

fn apply_copy_option(
    opts: &mut CopyOpts,
    opt: &CopyOption,
    quote_set: &mut bool,
    escape_set: &mut bool,
) -> PgWireResult<()> {
    match opt {
        CopyOption::Format(name) => apply_format(opts, &name.value)?,
        CopyOption::Delimiter(c) => opts.delimiter = single_byte(*c, "DELIMITER")?,
        CopyOption::Null(s) => opts.null_string = s.clone(),
        CopyOption::Header(on) => opts.header = *on,
        CopyOption::Quote(c) => {
            opts.quote = single_byte(*c, "QUOTE")?;
            *quote_set = true;
        }
        CopyOption::Escape(c) => {
            opts.escape = single_byte(*c, "ESCAPE")?;
            *escape_set = true;
        }
        CopyOption::Encoding(name) => {
            if !name.eq_ignore_ascii_case("utf8") && !name.eq_ignore_ascii_case("utf-8") {
                return Err(user_error(
                    SQLSTATE_NOT_SUPPORTED,
                    format!("COPY ENCODING \"{name}\" is not supported (UTF-8 only)"),
                ));
            }
        }
        CopyOption::Freeze(_)
        | CopyOption::ForceQuote(_)
        | CopyOption::ForceNotNull(_)
        | CopyOption::ForceNull(_) => {
            return Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                "COPY option is not supported (FREEZE / FORCE_QUOTE / FORCE_NOT_NULL / FORCE_NULL)",
            ));
        }
    }
    Ok(())
}

fn apply_legacy_option(opts: &mut CopyOpts, opt: &CopyLegacyOption) -> PgWireResult<()> {
    match opt {
        CopyLegacyOption::Csv(sub_opts) => {
            apply_format(opts, "csv")?;
            for sub in sub_opts {
                match sub {
                    CopyLegacyCsvOption::Header => opts.header = true,
                    CopyLegacyCsvOption::Quote(c) => opts.quote = single_byte(*c, "QUOTE")?,
                    CopyLegacyCsvOption::Escape(c) => opts.escape = single_byte(*c, "ESCAPE")?,
                    CopyLegacyCsvOption::ForceQuote(_) | CopyLegacyCsvOption::ForceNotNull(_) => {
                        return Err(user_error(
                            SQLSTATE_NOT_SUPPORTED,
                            "COPY FORCE QUOTE / FORCE NOT NULL is not supported",
                        ));
                    }
                }
            }
            Ok(())
        }
        CopyLegacyOption::Binary => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "COPY BINARY format is not supported (use text or CSV)",
        )),
        CopyLegacyOption::Delimiter(c) => {
            opts.delimiter = single_byte(*c, "DELIMITER")?;
            Ok(())
        }
        CopyLegacyOption::Null(s) => {
            opts.null_string = s.clone();
            Ok(())
        }
        CopyLegacyOption::Header => {
            opts.header = true;
            Ok(())
        }
        _ => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "legacy COPY option is not supported",
        )),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 记录解析：增量字节状态机（帧边界任意切分，跨帧行自动续接）
// ─────────────────────────────────────────────────────────────────────────────

/// 解析后的单元格：NULL 与文本分离（NULL 语义在格式层已判定）。
#[derive(Debug)]
enum Cell {
    Null,
    Text(String),
}

/// CSV 原始字段：保留「是否被引号包裹」——CSV 的 NULL 判据是「未引号且等于
/// null_string」（默认空串），而 `""` 是空字符串不是 NULL（PG 语义）。
struct RawField {
    bytes: Vec<u8>,
    quoted: bool,
}

struct CopyParser {
    opts: CopyOpts,
    carry: Vec<u8>,
    header_pending: bool,
    column_names: Vec<String>,
}

impl CopyParser {
    fn new(opts: CopyOpts, column_names: Vec<String>) -> Self {
        let header_pending = opts.header;
        Self {
            opts,
            carry: Vec::new(),
            header_pending,
            column_names,
        }
    }

    /// 追加一个数据帧，返回其中已完整的记录（每条 = 一行单元格）。
    fn feed(&mut self, chunk: &[u8]) -> PgWireResult<Vec<Vec<Cell>>> {
        if self.carry.len() + chunk.len() > MAX_LINE_BUFFER {
            return Err(user_error(
                "54000",
                "COPY input exceeded 64MB without a record terminator",
            ));
        }
        self.carry.extend_from_slice(chunk);
        let mut rows = Vec::new();
        while let Some(end) = self.record_end() {
            let mut record: Vec<u8> = self.carry.drain(..end).collect();
            record.pop(); // '\n'
            if record.last() == Some(&b'\r') {
                record.pop();
            }
            if let Some(cells) = self.parse_record(&record)? {
                rows.push(cells);
            }
        }
        Ok(rows)
    }

    /// 流结束（CopyDone）时冲刷 carry 里的末行（PG 接受无换行结尾的最后一顺）。
    fn finish(&mut self) -> PgWireResult<Option<Vec<Cell>>> {
        if self.carry.is_empty() {
            return Ok(None);
        }
        let record = std::mem::take(&mut self.carry);
        self.parse_record(&record)
    }

    fn parse_record(&mut self, record: &[u8]) -> PgWireResult<Option<Vec<Cell>>> {
        let cells = match self.opts.format {
            CopyFormat::Text => parse_text_record(record, &self.opts)?,
            CopyFormat::Csv => {
                let raw = parse_csv_record(record, &self.opts)?;
                raw.into_iter()
                    .map(|f| finalize_csv_field(f, &self.opts))
                    .collect::<PgWireResult<Vec<_>>>()?
            }
        };
        if self.header_pending {
            self.header_pending = false;
            if cells.len() != self.column_names.len() {
                return Err(copy_err(format!(
                    "COPY header has {} fields but {} columns were expected",
                    cells.len(),
                    self.column_names.len()
                )));
            }
            return Ok(None); // header 行不入数据
        }
        check_field_count(&cells, &self.column_names)?;
        Ok(Some(cells))
    }

    /// 找一条完整记录的结束位置（含 `\n`）。
    fn record_end(&self) -> Option<usize> {
        match self.opts.format {
            CopyFormat::Text => self.carry.iter().position(|&b| b == b'\n').map(|i| i + 1),
            CopyFormat::Csv => scan_csv_record_end(&self.carry, self.opts.quote, self.opts.escape),
        }
    }
}

fn check_field_count(cells: &[Cell], column_names: &[String]) -> PgWireResult<()> {
    if cells.len() > column_names.len() {
        return Err(copy_err("COPY: extra data after last expected column"));
    }
    if cells.len() < column_names.len() {
        let missing = &column_names[cells.len()];
        return Err(copy_err(format!("COPY: missing data for column \"{missing}\"")));
    }
    Ok(())
}

/// CSV 记录边界扫描：引号感知（引号内的 `\n` 不结束记录）。
fn scan_csv_record_end(buf: &[u8], quote: u8, escape: u8) -> Option<usize> {
    let mut in_quotes = false;
    let mut i = 0usize;
    while i < buf.len() {
        let b = buf[i];
        if in_quotes {
            if b == escape && escape != quote {
                i += 2; // 被转义的字节跳过（含引号）
                continue;
            }
            if b == quote {
                if buf.get(i + 1) == Some(&quote) {
                    i += 2; // "" → 字面引号，仍在引号内
                    continue;
                }
                in_quotes = false;
            }
            i += 1;
        } else if b == quote {
            in_quotes = true;
            i += 1;
        } else if b == b'\n' {
            return Some(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

/// text 格式：`\t` 分隔、反斜杠转义（`\N` NULL）、无引号概念。
fn parse_text_record(record: &[u8], opts: &CopyOpts) -> PgWireResult<Vec<Cell>> {
    let mut cells = Vec::new();
    let mut start = 0usize;
    for (i, &b) in record.iter().enumerate() {
        if b == opts.delimiter {
            cells.push(decode_text_field(&record[start..i], opts)?);
            start = i + 1;
        }
    }
    cells.push(decode_text_field(&record[start..], opts)?);
    Ok(cells)
}

fn decode_text_field(raw: &[u8], opts: &CopyOpts) -> PgWireResult<Cell> {
    if raw == opts.null_string.as_bytes() {
        return Ok(Cell::Null);
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] != b'\\' {
            out.push(raw[i]);
            i += 1;
            continue;
        }
        let Some(&next) = raw.get(i + 1) else {
            return Err(copy_err("COPY text format: field ends with a lone backslash"));
        };
        let decoded = match next {
            b'b' => 0x08,
            b'f' => 0x0C,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0B,
            b'\\' => b'\\',
            // PG 语义：其他反斜杠字符取字符本身
            other => other,
        };
        out.push(decoded);
        i += 2;
    }
    String::from_utf8(out)
        .map(Cell::Text)
        .map_err(|_| user_error("22021", "invalid byte sequence for encoding UTF8"))
}

/// CSV 格式：RFC4180 + PG 变体（escape == quote 时为双写引号）。
fn parse_csv_record(record: &[u8], opts: &CopyOpts) -> PgWireResult<Vec<RawField>> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Start,
        Plain,
        Quoted,
        AfterQuote,
    }
    let (d, q, e) = (opts.delimiter, opts.quote, opts.escape);
    let mut fields: Vec<RawField> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut state = State::Start;
    let mut i = 0usize;
    while i < record.len() {
        let b = record[i];
        match state {
            State::Start => {
                if b == q {
                    state = State::Quoted;
                    i += 1;
                } else if b == d {
                    fields.push(RawField {
                        bytes: std::mem::take(&mut cur),
                        quoted: false,
                    });
                    i += 1;
                } else if b == b'\r' {
                    return Err(copy_err("COPY CSV: unquoted carriage return found in data"));
                } else {
                    cur.push(b);
                    state = State::Plain;
                    i += 1;
                }
            }
            State::Plain => {
                if b == d {
                    fields.push(RawField {
                        bytes: std::mem::take(&mut cur),
                        quoted: false,
                    });
                    state = State::Start;
                    i += 1;
                } else if b == q {
                    return Err(copy_err("COPY CSV: quote character in unquoted field"));
                } else if b == b'\r' {
                    return Err(copy_err("COPY CSV: unquoted carriage return found in data"));
                } else {
                    cur.push(b);
                    i += 1;
                }
            }
            State::Quoted => {
                if b == e && e != q {
                    let Some(&next) = record.get(i + 1) else {
                        return Err(copy_err("COPY CSV: dangling escape in quoted field"));
                    };
                    cur.push(next);
                    i += 2;
                } else if b == q {
                    state = State::AfterQuote;
                    i += 1;
                } else {
                    cur.push(b);
                    i += 1;
                }
            }
            State::AfterQuote => {
                if b == q && e == q {
                    // "" → 字面引号，回到引号内
                    cur.push(q);
                    state = State::Quoted;
                    i += 1;
                } else if b == d {
                    fields.push(RawField {
                        bytes: std::mem::take(&mut cur),
                        quoted: true,
                    });
                    state = State::Start;
                    i += 1;
                } else {
                    return Err(copy_err("COPY CSV: unexpected data after closing quote"));
                }
            }
        }
    }
    match state {
        State::Quoted => Err(copy_err("COPY CSV: unterminated quoted field")),
        State::AfterQuote => {
            fields.push(RawField {
                bytes: std::mem::take(&mut cur),
                quoted: true,
            });
            Ok(fields)
        }
        State::Start | State::Plain => {
            fields.push(RawField {
                bytes: std::mem::take(&mut cur),
                quoted: false,
            });
            Ok(fields)
        }
    }
}

fn finalize_csv_field(field: RawField, opts: &CopyOpts) -> PgWireResult<Cell> {
    // NULL 判据：未引号且等于 null_string（默认空串）；`""` 是空字符串。
    if !field.quoted && field.bytes == opts.null_string.as_bytes() {
        return Ok(Cell::Null);
    }
    String::from_utf8(field.bytes)
        .map(Cell::Text)
        .map_err(|_| user_error("22021", "invalid byte sequence for encoding UTF8"))
}

// ─────────────────────────────────────────────────────────────────────────────
// 文本 → JSON 值强转（与 SQL INSERT 字面量同语义：数值/布尔/JSON 强转，
// 其余类型（日期/时间/Decimal/Enum/Uuid/数组/Vector）文本原样交 executor）
// ─────────────────────────────────────────────────────────────────────────────

fn coerce_cell(column: &str, ft: &FieldType, cell: Cell) -> PgWireResult<Value> {
    let text = match cell {
        Cell::Null => return Ok(Value::Null),
        Cell::Text(t) => t,
    };
    use FieldType::*;
    match ft {
        I64 | Serial => text
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| invalid_text(column, &text, "integer")),
        F64 => text
            .trim()
            .parse::<f64>()
            .map(Value::from)
            .map_err(|_| invalid_text(column, &text, "double precision")),
        Bool => parse_bool(column, &text),
        Json => serde_json::from_str(&text).map_err(|_| invalid_text(column, &text, "json")),
        // String / Date / Time / Timestamp / Decimal / Enum / Uuid / Array /
        // Struct / Vector：文本原样交给 executor（与 INSERT 'literal' 同路）。
        _ => Ok(Value::String(text)),
    }
}

fn parse_bool(column: &str, text: &str) -> PgWireResult<Value> {
    match text.trim().to_ascii_lowercase().as_str() {
        "t" | "true" | "yes" | "on" | "1" => Ok(Value::Bool(true)),
        "f" | "false" | "no" | "off" | "0" => Ok(Value::Bool(false)),
        _ => Err(invalid_text(column, text, "boolean")),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 会话：帧解析 + 批量落盘 + 隐式事务
// ─────────────────────────────────────────────────────────────────────────────

pub(crate) struct CopyInSession {
    db: Arc<PksDb>,
    table: String,
    columns: Vec<String>,
    col_types: Vec<FieldType>,
    parser: CopyParser,
    pending: Vec<HashMap<String, Value>>,
    rows_imported: u64,
    txn_id: Option<String>,
    /// true = 本会话自开的隐式事务（finish 时 Commit，abort 时 Rollback）
    owns_txn: bool,
}

impl CopyInSession {
    async fn open(
        db: &Arc<PksDb>,
        router: &Arc<PksSqlRouter>,
        table: String,
        columns: Vec<String>,
        col_types: Vec<FieldType>,
        opts: CopyOpts,
    ) -> PgWireResult<Self> {
        let mut txn_id = router.active_txn();
        let owns_txn = txn_id.is_none();
        if owns_txn {
            txn_id = Some(begin_implicit_txn(db).await?);
        }
        let column_names = columns.clone();
        Ok(Self {
            db: Arc::clone(db),
            table,
            columns,
            col_types,
            parser: CopyParser::new(opts, column_names),
            pending: Vec::new(),
            rows_imported: 0,
            txn_id,
            owns_txn,
        })
    }

    pub(crate) async fn feed(&mut self, chunk: &[u8]) -> PgWireResult<()> {
        for cells in self.parser.feed(chunk)? {
            self.push_row(cells)?;
        }
        while self.pending.len() >= FLUSH_ROWS {
            self.flush_batch().await?;
        }
        Ok(())
    }

    fn push_row(&mut self, cells: Vec<Cell>) -> PgWireResult<()> {
        let mut row = HashMap::with_capacity(cells.len());
        for ((column, ft), cell) in self.columns.iter().zip(&self.col_types).zip(cells) {
            row.insert(column.clone(), coerce_cell(column, ft, cell)?);
        }
        self.pending.push(row);
        Ok(())
    }

    async fn flush_batch(&mut self) -> PgWireResult<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let n = self.pending.len() as u64;
        let rows: Vec<Value> = self
            .pending
            .drain(..)
            .map(|row| Value::Object(row.into_iter().collect()))
            .collect();
        let mut via = HashMap::new();
        if let Some(txn) = &self.txn_id {
            via.insert("transaction_id".to_string(), txn.clone());
        }
        let req = DsqpRequest {
            operation: DsqpOperation::BulkInsert,
            table: self.table.clone(),
            data: Value::Array(rows),
            via,
            ..Default::default()
        };
        // BATCH-133：继承外围认证 Principal（多用户）；未注入则 super_admin
        //（与 execute_write 同口径：单 Key v1 = 全权凭证）。
        let pg_principal =
            principal_context::current().or_else(|| Some(Principal::super_admin("pgwire")));
        let resp = principal_context::scope_with_auth(
            pg_principal,
            None,
            self.db.execute_async(req),
        )
        .await
        .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("COPY insert failed: {e}")))?;
        if resp.status != "success" {
            return Err(user_error(
                SQLSTATE_INTERNAL,
                resp.error.unwrap_or_else(|| "COPY insert failed".into()),
            ));
        }
        self.rows_imported += n;
        Ok(())
    }

    /// 正常收尾：冲刷残余批次 +（自开的隐式事务）提交。返回总行数。
    pub(crate) async fn finish(mut self) -> PgWireResult<u64> {
        match self.finish_inner().await {
            Ok(rows) => Ok(rows),
            Err(e) => {
                self.abort().await;
                Err(e)
            }
        }
    }

    async fn finish_inner(&mut self) -> PgWireResult<u64> {
        if let Some(cells) = self.parser.finish()? {
            self.push_row(cells)?;
        }
        self.flush_batch().await?;
        if self.owns_txn {
            if let Some(txn) = &self.txn_id {
                commit_or_rollback(&self.db, txn, true).await?;
            }
        }
        Ok(self.rows_imported)
    }

    /// 异常收尾：丢弃未落盘行；自开的隐式事务回滚（显式事务留给客户端 ROLLBACK）。
    pub(crate) async fn abort(mut self) {
        self.pending.clear();
        if self.owns_txn {
            if let Some(txn) = &self.txn_id {
                // 尽力回滚；原始错误优先，回滚失败只记日志
                if let Err(e) = commit_or_rollback(&self.db, txn, false).await {
                    tracing::warn!("COPY implicit transaction rollback failed: {e}");
                }
            }
        }
    }
}

/// 开隐式事务（请求形态与 route.rs B-8 BEGIN 同款；super_admin 身份执行——
/// Begin 同样过授权层，匿名 principal 会被拒）。
async fn begin_implicit_txn(db: &Arc<PksDb>) -> PgWireResult<String> {
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        ..Default::default()
    };
    let resp = principal_context::scope_with_auth(
        Some(Principal::super_admin("pgwire")),
        None,
        db.execute_async(req),
    )
    .await
    .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("COPY: BEGIN failed: {e}")))?;
    resp.data
        .first()
        .and_then(|row| row.get("transaction_id"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| user_error(SQLSTATE_INTERNAL, "COPY: BEGIN returned no transaction_id"))
}

async fn commit_or_rollback(db: &Arc<PksDb>, txn: &str, commit: bool) -> PgWireResult<()> {
    let via = HashMap::from([("transaction_id".to_string(), txn.to_string())]);
    let req = DsqpRequest {
        operation: if commit {
            DsqpOperation::Commit
        } else {
            DsqpOperation::Rollback
        },
        via,
        ..Default::default()
    };
    let resp = principal_context::scope_with_auth(
        Some(Principal::super_admin("pgwire")),
        None,
        db.execute_async(req),
    )
    .await
    .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("COPY: transaction end failed: {e}")))?;
    if resp.status != "success" {
        return Err(user_error(
            SQLSTATE_INTERNAL,
            resp.error
                .unwrap_or_else(|| "COPY: transaction end failed".into()),
        ));
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 网关：语句阶段建会话并返回 CopyIn；非 STDIN 形态诚实拒绝
// ─────────────────────────────────────────────────────────────────────────────

/// COPY 网关（simple/extended `do_query` 前置）。非 COPY 语句返回 `None`
/// （原路 `classify_sql`/网关处理）。
pub(crate) async fn try_copy_gateway(
    ctx: &Arc<PksSessionContext>,
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
    sql: &str,
    slot: &Arc<CopySlot>,
) -> Option<PgWireResult<Response>> {
    let trimmed = sql.trim().trim_end_matches(';');
    if !trimmed
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("copy "))
    {
        return None;
    }
    Some(handle_copy_statement(ctx, db, router, trimmed, slot).await)
}

async fn handle_copy_statement(
    ctx: &Arc<PksSessionContext>,
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
    sql: &str,
    slot: &Arc<CopySlot>,
) -> PgWireResult<Response> {
    let parsed = parse_sql(sql)
        .map_err(|e| user_error(SQLSTATE_SYNTAX, format!("parse error: {e}")))?;
    let (source, to, target, options, legacy_options) = match parsed.as_slice() {
        [Statement::Copy {
            source,
            to,
            target,
            options,
            legacy_options,
            ..
        }] => (source, *to, target, options, legacy_options),
        _ => {
            return Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                "COPY: exactly one COPY statement is supported per query",
            ));
        }
    };
    match (to, target) {
        (false, CopyTarget::Stdin) => {
            let opts = build_copy_opts(options, legacy_options)?;
            copy_in_start(db, router, source, opts, slot).await
        }
        (true, CopyTarget::Stdout) => {
            let opts = build_copy_opts(options, legacy_options)?;
            copy_out_response(ctx, db, source, &opts).await
        }
        (_, CopyTarget::File { .. } | CopyTarget::Program { .. }) => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "server-side COPY file/PROGRAM target is not supported; use client-side \\copy (psql) or COPY ... FROM STDIN / TO STDOUT",
        )),
        _ => Err(user_error(
            SQLSTATE_SYNTAX,
            "COPY: direction and target do not match",
        )),
    }
}

async fn copy_in_start(
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
    source: &CopySource,
    opts: CopyOpts,
    slot: &Arc<CopySlot>,
) -> PgWireResult<Response> {
    let CopySource::Table { table_name, columns } = source else {
        return Err(user_error(
            SQLSTATE_SYNTAX,
            "COPY FROM STDIN requires a table source",
        ));
    };
    let table = object_name_to_table(table_name);
    let (col_names, col_types) = {
        let Some(entity) = db.entity_graph_handle().get(&table) else {
            return Err(user_error(
                "42P01",
                format!("COPY: relation \"{table}\" does not exist"),
            ));
        };
        resolve_columns(&entity, columns)?
    };
    if !pks_datafusion::router::procedural::generated_columns_for(db, &table).is_empty() {
        return Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            format!("COPY into table \"{table}\" with GENERATED columns is not supported yet"),
        ));
    }
    let ncols = col_names.len();
    let session = CopyInSession::open(db, router, table, col_names, col_types, opts).await?;
    // 槽里若有残留会话（上一个 COPY 异常未清），先丢弃并回滚其隐式事务。
    // 注意：guard 必须在 await 前释放（std MutexGuard 非 Send）。
    let stale = { slot.lock().expect("copy slot poisoned").take() };
    if let Some(stale) = stale {
        stale.abort().await;
    }
    *slot.lock().expect("copy slot poisoned") = Some(session);
    Ok(Response::CopyIn(CopyResponse::new(
        0, // 文本线格式（CSV 是 SQL 层格式，线格式仍为 text）
        ncols,
        stream::empty(),
    )))
}

/// COPY ... TO STDOUT（切片 2）：执行源查询 → 逐行渲染 text/CSV 帧 →
/// `Response::CopyOut`。框架（`api/copy.rs:send_copy_out_response`）负责发
/// CopyOutResponse 头、流式 CopyData、CopyDone 与 CommandComplete("COPY n")，
/// 这里只构造流。诚实注记：框架按帧计行，HEADER 打开时 tag 行数多算 1
/// （PG 客户端普遍不解析 COPY 标签行数，可接受）。
async fn copy_out_response(
    ctx: &Arc<PksSessionContext>,
    db: &Arc<PksDb>,
    source: &CopySource,
    opts: &CopyOpts,
) -> PgWireResult<Response> {
    let sql = copy_out_query(db, source)?;
    let df = principal_context::scope_with_auth(
        Some(Principal::super_admin("pgwire")),
        None,
        ctx.sql_dataframe(&sql),
    )
    .await
    .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("COPY TO plan failed: {e}")))?;
    let schema = Arc::new(df.schema().as_arrow().clone());
    let batches = df
        .collect()
        .await
        .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("COPY TO execution failed: {e}")))?;
    Ok(Response::CopyOut(build_copy_out_response(
        &schema, &batches, opts,
    )))
}

fn copy_out_query(db: &Arc<PksDb>, source: &CopySource) -> PgWireResult<String> {
    match source {
        CopySource::Table {
            table_name,
            columns,
        } => {
            let table = object_name_to_table(table_name);
            // 默认导出用户列；`_pks_` 前缀系统列（uid/owner/seq）对用户透明，不导出。
            // 注意：此处**不用**双引号包裹标识符——本引擎的方言改写链把 "x" 当
            // 字符串字面量（df_compat Utf8("x")），会整列变成常量字面量。
            let cols: Vec<String> = if columns.is_empty() {
                let Some(entity) = db.entity_graph_handle().get(&table) else {
                    return Err(user_error(
                        "42P01",
                        format!("COPY: relation \"{table}\" does not exist"),
                    ));
                };
                entity
                    .fields
                    .iter()
                    .filter(|f| !f.name.starts_with("_pks_"))
                    .map(|f| f.name.clone())
                    .collect()
            } else {
                columns.iter().map(|c| c.value.clone()).collect()
            };
            if cols.is_empty() {
                Ok(format!("SELECT * FROM {table}"))
            } else {
                Ok(format!("SELECT {} FROM {table}", cols.join(", ")))
            }
        }
        CopySource::Query(query) => Ok(query.to_string()),
    }
}

fn build_copy_out_response(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    opts: &CopyOpts,
) -> CopyResponse {
    let ncols = schema.fields().len();
    let mut frames: Vec<PgWireResult<CopyData>> = Vec::new();
    if opts.header {
        frames.push(Ok(CopyData::new(Bytes::from(render_header_row(
            schema, opts,
        )))));
    }
    for batch in batches {
        for row in 0..batch.num_rows() {
            frames.push(Ok(CopyData::new(Bytes::from(render_out_row(
                batch, row, opts,
            )))));
        }
    }
    CopyResponse::new(0, ncols, stream::iter(frames))
}

fn render_header_row(schema: &SchemaRef, opts: &CopyOpts) -> String {
    let delim = (opts.delimiter as char).to_string();
    let names: Vec<String> = schema
        .fields()
        .iter()
        .map(|f| escape_out_field(f.name(), opts))
        .collect();
    let mut line = names.join(&delim);
    line.push('\n');
    line
}

fn render_out_row(batch: &RecordBatch, row: usize, opts: &CopyOpts) -> String {
    let mut line = String::new();
    for (i, field) in batch.schema().fields().iter().enumerate() {
        if i > 0 {
            line.push(opts.delimiter as char);
        }
        let array = batch.column(i);
        if array.is_null(row) {
            line.push_str(&render_null(opts));
        } else {
            let text = value_to_text(array.as_ref(), field.data_type(), row);
            line.push_str(&escape_out_field(&text, opts));
        }
    }
    line.push('\n');
    line
}

fn render_null(opts: &CopyOpts) -> String {
    match opts.format {
        CopyFormat::Text => "\\N".to_string(),
        CopyFormat::Csv => opts.null_string.clone(),
    }
}

fn escape_out_field(text: &str, opts: &CopyOpts) -> String {
    match opts.format {
        CopyFormat::Text => {
            let delim = opts.delimiter as char;
            let mut out = String::with_capacity(text.len());
            for c in text.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == delim => {
                        out.push('\\');
                        out.push(c);
                    }
                    c => out.push(c),
                }
            }
            out
        }
        CopyFormat::Csv => {
            let delim = opts.delimiter as char;
            let quote = opts.quote as char;
            let needs_quote = text.contains(delim)
                || text.contains(quote)
                || text.contains('\n')
                || text.contains('\r')
                || (!opts.null_string.is_empty() && text == opts.null_string);
            if !needs_quote {
                return text.to_string();
            }
            let mut out = String::with_capacity(text.len() + 2);
            out.push(quote);
            for c in text.chars() {
                if c == quote {
                    out.push(quote);
                }
                out.push(c);
            }
            out.push(quote);
            out
        }
    }
}

fn object_name_to_table(name: &ObjectName) -> String {
    name.0
        .last()
        .map(|part| match part {
            ObjectNamePart::Identifier(ident) => ident.value.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn resolve_columns(
    entity: &EntityDef,
    declared: &[Ident],
) -> PgWireResult<(Vec<String>, Vec<FieldType>)> {
    let names: Vec<&str> = if declared.is_empty() {
        // 默认列清单 = 用户列；引擎注入的系统列（_pks_uid/_pks_owner/_pks_seq，
        // `_pks_` 前缀——与 db_ddl.rs has_user_fields 同款判据）由写路径自动
        // 盖章/回填，COPY 不得要求客户端提供。
        entity
            .fields
            .iter()
            .filter(|f| !f.name.starts_with("_pks_"))
            .map(|f| f.name.as_str())
            .collect()
    } else {
        declared.iter().map(|id| id.value.as_str()).collect()
    };
    let mut columns = Vec::with_capacity(names.len());
    let mut types = Vec::with_capacity(names.len());
    for name in names {
        let Some(field) = entity.fields.iter().find(|f| f.name == name) else {
            return Err(user_error(
                "42703",
                format!("COPY: column \"{name}\" does not exist"),
            ));
        };
        if matches!(
            field.field_type,
            FieldType::Bytes | FieldType::Struct { .. } | FieldType::Interval { .. }
        ) {
            return Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                format!(
                    "COPY: column \"{name}\" has a type not supported by COPY yet (BYTES/STRUCT/INTERVAL)"
                ),
            ));
        }
        columns.push(field.name.clone());
        types.push(field.field_type.clone());
    }
    Ok((columns, types))
}

// ─────────────────────────────────────────────────────────────────────────────
// CopyHandler：数据帧消费
// ─────────────────────────────────────────────────────────────────────────────

pub(crate) struct PksCopyHandler {
    pub(crate) slot: Arc<CopySlot>,
}

fn take_session(slot: &Arc<CopySlot>) -> PgWireResult<CopyInSession> {
    slot.lock()
        .expect("copy slot poisoned")
        .take()
        .ok_or_else(|| {
            user_error(
                SQLSTATE_INTERNAL,
                "COPY data received without an active COPY FROM STDIN session",
            )
        })
}

#[async_trait]
impl CopyHandler for PksCopyHandler {
    async fn on_copy_data<C>(&self, _client: &mut C, copy_data: CopyData) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let mut session = take_session(&self.slot)?;
        match session.feed(&copy_data.data).await {
            Ok(()) => {
                *self.slot.lock().expect("copy slot poisoned") = Some(session);
                Ok(())
            }
            Err(e) => {
                // 失败即回滚隐式事务（PG：COPY 单语句原子），会话丢弃
                session.abort().await;
                Err(e)
            }
        }
    }

    async fn on_copy_done<C>(&self, client: &mut C, _done: CopyDone) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let session = take_session(&self.slot)?;
        let rows = session.finish().await?;
        // 框架对 CopyIn 不代发 CommandComplete（只补 ReadyForQuery）——此处自补，
        // 与 send_copy_out_response 对 CopyOut 的处理对称。
        let tag = Tag::new("COPY").with_rows(rows as usize);
        client
            .send(PgWireBackendMessage::CommandComplete(tag.into()))
            .await?;
        Ok(())
    }

    async fn on_copy_fail<C>(&self, _client: &mut C, fail: CopyFail) -> PgWireError
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        // guard 在 await 前释放（std MutexGuard 非 Send）
        let session = { self.slot.lock().expect("copy slot poisoned").take() };
        if let Some(session) = session {
            session.abort().await;
        }
        user_error(
            "57014",
            format!("COPY FROM STDIN cancelled by sender: {}", fail.message),
        )
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 测试（plan64 切片1）
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod copy_tests {
    use super::*;

    fn csv_opts() -> CopyOpts {
        CopyOpts {
            format: CopyFormat::Csv,
            delimiter: b',',
            null_string: String::new(),
            header: false,
            quote: b'"',
            escape: b'"',
        }
    }

    fn text_parser() -> CopyParser {
        CopyParser::new(CopyOpts::default(), vec!["a".into(), "b".into(), "c".into()])
    }

    fn csv_parser() -> CopyParser {
        CopyParser::new(csv_opts(), vec!["a".into(), "b".into()])
    }

    fn cells_to_strings(cells: &[Cell]) -> Vec<Option<String>> {
        cells
            .iter()
            .map(|c| match c {
                Cell::Null => None,
                Cell::Text(t) => Some(t.clone()),
            })
            .collect()
    }

    // ── text 格式 ──

    #[test]
    fn text_record_basic_and_null() {
        let mut p = text_parser();
        let rows = p.feed(b"1\thello\t15\n2\t\\N\t20\n").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            cells_to_strings(&rows[0]),
            vec![Some("1".into()), Some("hello".into()), Some("15".into())]
        );
        assert_eq!(cells_to_strings(&rows[1])[1], None); // \N → NULL
    }

    #[test]
    fn text_record_escapes() {
        let mut p = text_parser();
        // a\tb: 转义 tab 后单字段；\\N: 字面反斜杠+N（非 NULL）
        let rows = p.feed(b"1\ta\\tb\tc\n2\t\\\\N\td\n").unwrap();
        assert_eq!(cells_to_strings(&rows[0])[1], Some("a\tb".into()));
        assert_eq!(cells_to_strings(&rows[1])[1], Some("\\N".into()));
    }

    #[test]
    fn text_record_cross_frame_line() {
        let mut p = text_parser();
        assert!(p.feed(b"1\thel").unwrap().is_empty());
        let rows = p.feed(b"lo\t3\n").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(cells_to_strings(&rows[0])[1], Some("hello".into()));
    }

    #[test]
    fn text_missing_field_rejected() {
        let mut p = text_parser();
        let err = p.feed(b"1\tonly-two\n").unwrap_err();
        assert!(matches!(err, PgWireError::UserError(_)));
    }

    // ── CSV 格式 ──

    #[test]
    fn csv_quoted_delimiter_and_doubled_quote() {
        let mut p = csv_parser();
        let rows = p.feed(b"1,\"x,y\"\n2,\"say \"\"hi\"\"\"\n").unwrap();
        assert_eq!(cells_to_strings(&rows[0]), vec![Some("1".into()), Some("x,y".into())]);
        assert_eq!(cells_to_strings(&rows[1])[1], Some("say \"hi\"".into()));
    }

    #[test]
    fn csv_unquoted_empty_is_null_quoted_is_empty_string() {
        let mut p = csv_parser();
        let rows = p.feed(b"1,\n2,\"\"\n").unwrap();
        assert_eq!(cells_to_strings(&rows[0])[1], None);
        assert_eq!(cells_to_strings(&rows[1])[1], Some(String::new()));
    }

    #[test]
    fn csv_embedded_newline_across_frames() {
        let mut p = csv_parser();
        assert!(p.feed(b"1,\"line1").unwrap().is_empty()); // 引号未闭合，不产行
        let rows = p.feed(b"\nline2\"\n").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(cells_to_strings(&rows[0])[1], Some("line1\nline2".into()));
    }

    #[test]
    fn csv_header_skipped() {
        let mut p = CopyParser::new(
            CopyOpts {
                header: true,
                ..csv_opts()
            },
            vec!["a".into(), "b".into()],
        );
        let rows = p.feed(b"a,b\n1,2\n").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(cells_to_strings(&rows[0]), vec![Some("1".into()), Some("2".into())]);
    }

    #[test]
    fn csv_unterminated_quote_rejected() {
        let mut p = csv_parser();
        p.feed(b"1,\"open\n").unwrap(); // 引号内换行，累积
        assert!(p.finish().is_err());
    }

    // ── 类型强转 ──

    #[test]
    fn coerce_numeric_bool_json() {
        assert_eq!(
            coerce_cell("a", &FieldType::I64, Cell::Text("42".into())).unwrap(),
            Value::from(42)
        );
        assert_eq!(
            coerce_cell("a", &FieldType::F64, Cell::Text("1.5".into())).unwrap(),
            Value::from(1.5)
        );
        assert_eq!(
            coerce_cell("a", &FieldType::Bool, Cell::Text("t".into())).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            coerce_cell("a", &FieldType::Json, Cell::Text("{\"k\":1}".into())).unwrap(),
            serde_json::json!({"k": 1})
        );
        // 字符串列数字保持文本
        assert_eq!(
            coerce_cell("a", &FieldType::String, Cell::Text("42".into())).unwrap(),
            Value::String("42".into())
        );
    }

    #[test]
    fn coerce_bad_values_rejected() {
        assert!(coerce_cell("a", &FieldType::I64, Cell::Text("abc".into())).is_err());
        assert!(coerce_cell("a", &FieldType::Bool, Cell::Text("maybe".into())).is_err());
        assert!(coerce_cell("a", &FieldType::Json, Cell::Text("{bad".into())).is_err());
    }

    // ── 选项解析 ──

    #[test]
    fn opts_csv_and_legacy_header() {
        use sqlparser::ast::{CopyLegacyOption, CopyOption, Ident};
        let opts = build_copy_opts(
            &[CopyOption::Format(Ident::new("csv"))],
            &[CopyLegacyOption::Csv(vec![CopyLegacyCsvOption::Header])],
        )
        .unwrap();
        assert_eq!(opts.format, CopyFormat::Csv);
        assert_eq!(opts.delimiter, b',');
        assert!(opts.header);
        assert_eq!(opts.null_string, "");
    }

    #[test]
    fn opts_binary_rejected() {
        use sqlparser::ast::{CopyOption, Ident};
        let err = build_copy_opts(&[CopyOption::Format(Ident::new("binary"))], &[]).unwrap_err();
        assert!(matches!(err, PgWireError::UserError(_)));
    }

    #[test]
    fn opts_header_on_text_rejected() {
        use sqlparser::ast::CopyOption;
        assert!(build_copy_opts(&[CopyOption::Header(true)], &[]).is_err());
    }

    // ── 集成（open_memory 真引擎，不起 socket）──

    type Handles = (Arc<PksSessionContext>, Arc<PksDb>, Arc<PksSqlRouter>);

    fn handles() -> Handles {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let ctx = Arc::new(PksSessionContext::new(&db));
        let router = Arc::new(PksSqlRouter::with_context(Arc::clone(&db), Arc::clone(&ctx)));
        (ctx, db, router)
    }

    async fn exec(h: &Handles, sql: &str) -> PgWireResult<Vec<Response>> {
        let (ctx, db, router) = h;
        route_and_execute(ctx, db, router, sql, 10_000).await
    }

    async fn fetch(h: &Handles, sql: &str) -> Vec<Value> {
        let (_, _, router) = h;
        principal_context::scope_with_auth(
            Some(Principal::super_admin("copy-test")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("execute_rows")
    }

    #[tokio::test]
    async fn copy_from_stdin_end_to_end() {
        let h = handles();
        exec(&h, "CREATE TABLE t_copy (a INT PRIMARY KEY, b TEXT, c INT)")
            .await
            .expect("create");
        let slot = new_copy_slot();
        let resp = try_copy_gateway(
            &h.0,
            &h.1,
            &h.2,
            "COPY t_copy FROM STDIN WITH (FORMAT csv)",
            &slot,
        )
        .await
        .expect("gateway hit")
        .expect("copy accepted");
        assert!(matches!(resp, Response::CopyIn(_)));

        let mut session = slot.lock().unwrap().take().expect("session registered");
        session.feed(b"1,hello,10\n2,\"wor").await.unwrap();
        session.feed(b"ld\",20\n").await.unwrap();
        let n = session.finish().await.unwrap();
        assert_eq!(n, 2);

        let rows = fetch(&h, "SELECT a FROM t_copy").await;
        assert_eq!(rows.len(), 2);
    }

    #[tokio::test]
    async fn copy_inside_explicit_txn_piggybacks_commit() {
        let h = handles();
        exec(&h, "CREATE TABLE t_txn (a INT PRIMARY KEY, b TEXT)")
            .await
            .expect("create");
        exec(&h, "BEGIN").await.expect("begin");
        let slot = new_copy_slot();
        try_copy_gateway(&h.0, &h.1, &h.2, "COPY t_txn FROM STDIN", &slot)
            .await
            .expect("gateway hit")
            .expect("copy accepted");
        let mut session = slot.lock().unwrap().take().expect("session");
        session.feed(b"1\tabc\n").await.unwrap();
        assert_eq!(session.finish().await.unwrap(), 1); // 显式事务内不自动提交
        exec(&h, "COMMIT").await.expect("commit");
        let rows = fetch(&h, "SELECT a FROM t_txn").await;
        assert_eq!(rows.len(), 1);
    }

    #[tokio::test]
    async fn copy_inside_explicit_txn_rollback_discards() {
        let h = handles();
        exec(&h, "CREATE TABLE t_rb (a INT PRIMARY KEY, b TEXT)")
            .await
            .expect("create");
        exec(&h, "BEGIN").await.expect("begin");
        let slot = new_copy_slot();
        try_copy_gateway(&h.0, &h.1, &h.2, "COPY t_rb FROM STDIN", &slot)
            .await
            .expect("gateway hit")
            .expect("copy accepted");
        let mut session = slot.lock().unwrap().take().expect("session");
        session.feed(b"1\tabc\n").await.unwrap();
        session.finish().await.unwrap();
        exec(&h, "ROLLBACK").await.expect("rollback");
        let rows = fetch(&h, "SELECT a FROM t_rb").await;
        assert_eq!(rows.len(), 0, "ROLLBACK 必须撤掉 COPY 写入");
    }

    #[tokio::test]
    async fn copy_error_mid_stream_rolls_back_implicit_txn() {
        let h = handles();
        exec(&h, "CREATE TABLE t_err (a INT PRIMARY KEY, b INT)")
            .await
            .expect("create");
        let slot = new_copy_slot();
        try_copy_gateway(&h.0, &h.1, &h.2, "COPY t_err FROM STDIN WITH (FORMAT csv)", &slot)
            .await
            .expect("gateway hit")
            .expect("copy accepted");
        let mut session = slot.lock().unwrap().take().expect("session");
        assert!(session.feed(b"1,10\nx,20\n").await.is_err());
        session.abort().await; // on_copy_data 错误路径同款
        let rows = fetch(&h, "SELECT a FROM t_err").await;
        assert_eq!(rows.len(), 0, "COPY 失败必须整条回滚（隐式事务）");
    }

    #[tokio::test]
    async fn copy_rejects_unsupported_shapes() {
        let h = handles();
        // 服务器端文件目标拒绝
        let err = try_copy_gateway(&h.0, &h.1, &h.2, "COPY t FROM 'x.csv'", &new_copy_slot())
            .await
            .expect("gateway hit")
            .unwrap_err();
        assert!(matches!(err, PgWireError::UserError(_)));
        // 未知表
        let err = try_copy_gateway(&h.0, &h.1, &h.2, "COPY nope FROM STDIN", &new_copy_slot())
            .await
            .expect("gateway hit")
            .unwrap_err();
        assert!(matches!(err, PgWireError::UserError(_)));
    }

    async fn drain_copy_out(resp: Response) -> String {
        use futures::StreamExt;
        match resp {
            Response::CopyOut(copy) => {
                let mut stream = copy.data_stream;
                let mut out = String::new();
                while let Some(item) = stream.next().await {
                    let data = item.expect("copy frame");
                    out.push_str(&String::from_utf8_lossy(&data.data));
                }
                out
            }
            other => panic!("expected CopyOut, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn copy_to_stdout_renders_csv_and_text() {
        let h = handles();
        exec(&h, "CREATE TABLE t_out (a INT PRIMARY KEY, b TEXT)")
            .await
            .expect("create");
        exec(&h, "INSERT INTO t_out (a, b) VALUES (1, 'alice')")
            .await
            .expect("insert 1");
        exec(&h, "INSERT INTO t_out (a, b) VALUES (2, 'x,y')")
            .await
            .expect("insert 2");
        let raw = fetch(&h, "SELECT a, b FROM t_out").await;
        assert!(
            format!("{raw:?}").contains("alice"),
            "raw rows: {raw:?}"
        );

        // CSV：含分隔符的值自动加引号；系统列（_pks_*）不出现在导出里
        let resp = try_copy_gateway(
            &h.0,
            &h.1,
            &h.2,
            "COPY t_out TO STDOUT WITH (FORMAT csv)",
            &new_copy_slot(),
        )
        .await
        .expect("gateway hit")
        .expect("copy out accepted");
        let text = drain_copy_out(resp).await;
        assert!(text.contains("1,alice\n"), "got: {text}");
        assert!(text.contains("2,\"x,y\"\n"), "got: {text}");
        assert!(
            !text.contains("_pks_"),
            "system columns must not be exported: {text}"
        );

        // text 格式：默认 \t 分隔
        let resp = try_copy_gateway(&h.0, &h.1, &h.2, "COPY t_out TO STDOUT", &new_copy_slot())
            .await
            .expect("gateway hit")
            .expect("copy out accepted");
        let text = drain_copy_out(resp).await;
        assert!(text.contains("1\talice\n"), "got: {text}");
    }
}
