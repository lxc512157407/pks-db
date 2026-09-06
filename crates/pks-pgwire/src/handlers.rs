//! PG wire handlers：认证 + 简单/扩展查询。
//!
//! 所有查询复用 `PksSessionContext`（先 plan 拿 schema 再执行拿行）——零新执行
//! 路径，这是本模块"不重复造轮子"的核心约束。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use futures::stream;
use pgwire::api::auth::cleartext::CleartextPasswordAuthStartupHandler;
use pgwire::api::auth::{AuthSource, LoginInfo, Password, ServerParameterProvider, StartupHandler};
use pgwire::api::portal::{Format, Portal};
use pgwire::api::query::{ExtendedQueryHandler, SimpleQueryHandler};
use pgwire::api::results::{FieldInfo, QueryResponse, Response};
use pgwire::api::stmt::QueryParser;
use pgwire::api::PgWireServerHandlers;
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use postgres_types::Type as PgType;

use crate::auth::principal_context;
use crate::auth::Principal;
use crate::datafusion::PksSessionContext;
use crate::engine::PksDb;
use crate::pgwire::encode::{record_batches_to_data_rows, schema_to_field_infos};
/// SQLSTATE：语法/解析错误（PG 附录 A errcodes）
const SQLSTATE_SYNTAX: &str = "42601";
/// SQLSTATE：feature not supported（v1 只读边界）
const SQLSTATE_NOT_SUPPORTED: &str = "0A000";
/// SQLSTATE：internal error
const SQLSTATE_INTERNAL: &str = "XX000";
/// SQLSTATE：invalid password / 认证失败
const SQLSTATE_INVALID_AUTH: &str = "28P01";

fn user_error(sqlstate: &str, message: impl Into<String>) -> PgWireError {
    PgWireError::UserError(Box::new(ErrorInfo::new(
        "ERROR".to_string(),
        sqlstate.to_string(),
        message.into(),
    )))
}

// ─────────────────────────────────────────────────────────────────────────────
// 认证
// ─────────────────────────────────────────────────────────────────────────────

/// cleartext 密码源：密码 = `PKS_SERVER_API_KEY`（与 HTTP 入口同一凭证面）。
///
/// 未配置 API Key 时拒绝所有登录（fail-closed，与 HTTP `insecure_dev` 语义不同：
/// wire 协议面向网络，不提供免密模式）。
#[derive(Debug)]
struct PksAuthSource {
    api_key: Option<Arc<str>>,
}

#[async_trait]
impl AuthSource for PksAuthSource {
    async fn get_password(&self, _login: &LoginInfo) -> PgWireResult<Password> {
        match &self.api_key {
            Some(key) => Ok(Password::new(None, key.as_bytes().to_vec())),
            // pgwire 的 cleartext handler 拿到 Err 会以 invalid password 拒绝登录
            None => Err(user_error(
                SQLSTATE_INVALID_AUTH,
                "no API key configured: set PKS_SERVER_API_KEY to enable PG wire login",
            )),
        }
    }
}

/// 握手参数：驱动兼容的最小集合（psql/psycopg/JDBC 启动时都会读取）。
struct PksParameterProvider {
    server_version: String,
}

impl ServerParameterProvider for PksParameterProvider {
    fn server_parameters<C>(&self, _client: &C) -> Option<HashMap<String, String>>
    where
        C: pgwire::api::ClientInfo,
    {
        let mut params = HashMap::new();
        params.insert("server_version".to_string(), self.server_version.clone());
        params.insert("server_encoding".to_string(), "UTF8".to_string());
        params.insert("client_encoding".to_string(), "UTF8".to_string());
        params.insert("DateStyle".to_string(), "ISO".to_string());
        params.insert("standard_conforming_strings".to_string(), "on".to_string());
        params.insert("integer_datetimes".to_string(), "on".to_string());
        Some(params)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 查询执行（simple + extended 共用）
// ─────────────────────────────────────────────────────────────────────────────

/// 只读门：仅放行 `Statement::Query`（SELECT / CTE-SELECT）。
///
/// v1 是明示的只读协议面——写语句（INSERT/UPDATE/DELETE/DDL/EXPLAIN/SHOW 等
/// 其余变体）一律 0A000 拒绝。EXPLAIN 走 DataFusion 另有 API 面，不在此处放开。
fn classify_read_only(sql: &str) -> PgWireResult<()> {
    let parsed = crate::sql_compat::parser::parse_sql(sql)
        .map_err(|e| user_error(SQLSTATE_SYNTAX, format!("parse error: {e}")))?;
    match parsed.as_slice() {
        [stmt] if matches!(stmt, sqlparser::ast::Statement::Query(_)) => Ok(()),
        // 空语句（psql 发 ";"/空串的概率低，simple query 空串由 pgwire 框架拦）
        _ => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "read-only protocol surface: only SELECT statements are supported in v1",
        )),
    }
}

/// plan → schema + 执行 → 行，super_admin 身份下运行（API Key = 全权凭证，
/// 与 HTTP 入口契约一致）。
async fn plan_and_execute(
    ctx: &PksSessionContext,
    sql: &str,
    max_rows: usize,
) -> PgWireResult<(Arc<Vec<FieldInfo>>, Vec<pgwire::messages::data::DataRow>)> {
    let df = principal_context::scope_with_auth(
        Some(Principal::super_admin("pgwire")),
        None,
        ctx.sql_dataframe(sql),
    )
    .await
    .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("plan/execute failed: {e}")))?;

    // DFSchema → Arrow Schema（列信息以 arrow 形态给 wire 层）
    let schema = Arc::new(df.schema().as_arrow().clone());
    let batches = df
        .collect()
        .await
        .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("execution failed: {e}")))?;

    let fields = schema_to_field_infos(&schema);
    let rows = record_batches_to_data_rows(&batches, &schema, max_rows)?;
    Ok((fields, rows))
}

fn query_response(
    fields: Arc<Vec<FieldInfo>>,
    rows: Vec<pgwire::messages::data::DataRow>,
) -> Response {
    let stream = stream::iter(rows.into_iter().map(Ok));
    let resp = QueryResponse::new(fields, stream);
    // command_tag 保持框架默认 "SELECT"——pgwire 框架在 send_query_response
    // 里会 Tag::new(tag).with_rows(rows) 自动拼行数。此前手动填 "SELECT {n}"
    // 会产出 "SELECT 4 4"（双行数）——psycopg 宽容不解析 tag，lib/pq 严格
    // 解析数字部分直接报错（go_e2e 发现：could not parse commandTag）。
    Response::Query(resp)
}

// ─────────────────────────────────────────────────────────────────────────────
// Handlers 聚合
// ─────────────────────────────────────────────────────────────────────────────

/// PG wire 连接 handlers 聚合体。`Clone` 廉价（全 Arc 字段），每连接一个副本。
#[derive(Clone)]
pub struct PksPgWireHandlers {
    /// 共享会话上下文：DataFusion SessionContext 并发安全；v1 只读（无 CREATE
    /// 临时表），跨连接共享无状态歧义。新表由每次 `sql_dataframe` 内的
    /// `register_all()` 补注册。持有 ctx 即持有 storage/entity_graph 的 Arc。
    ctx: Arc<PksSessionContext>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
    server_version: String,
}

impl PksPgWireHandlers {
    pub fn new(db: Arc<PksDb>, api_key: Option<Arc<str>>, max_rows: usize) -> Self {
        let ctx = Arc::new(PksSessionContext::new(&db));
        Self {
            ctx,
            api_key,
            max_rows,
            server_version: format!("PKS-DB {} (pgwire v1)", pks_executor::PKS_DB_VERSION),
        }
    }
}

impl PgWireServerHandlers for PksPgWireHandlers {
    fn startup_handler(&self) -> Arc<impl StartupHandler> {
        Arc::new(CleartextPasswordAuthStartupHandler::new(
            PksAuthSource {
                api_key: self.api_key.clone(),
            },
            PksParameterProvider {
                server_version: self.server_version.clone(),
            },
        ))
    }

    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::new(PksSimpleQueryHandler {
            ctx: Arc::clone(&self.ctx),
            max_rows: self.max_rows,
        })
    }

    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        Arc::new(PksExtendedQueryHandler {
            ctx: Arc::clone(&self.ctx),
            max_rows: self.max_rows,
        })
    }
    // copy/cancel/error handler 用 pgwire 默认 Noop（COPY → FATAL not implemented，
    // 符合 v1 边界）；error handler 默认实现足够。
}

// ── simple query ──

struct PksSimpleQueryHandler {
    ctx: Arc<PksSessionContext>,
    max_rows: usize,
}

#[async_trait]
impl SimpleQueryHandler for PksSimpleQueryHandler {
    async fn do_query<C>(
        &self,
        _client: &mut C,
        query: &str,
    ) -> PgWireResult<Vec<Response>>
    where
        C: pgwire::api::ClientInfo
            + pgwire::api::ClientPortalStore
            + futures::Sink<pgwire::messages::PgWireBackendMessage>
            + Unpin
            + Send
            + Sync,
        C::PortalStore: pgwire::api::store::PortalStore,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as futures::Sink<pgwire::messages::PgWireBackendMessage>>::Error>,
    {
        let sql = query.trim();
        if sql.is_empty() || sql == ";" {
            return Ok(vec![Response::EmptyQuery]);
        }
        classify_read_only(sql)?;
        let (fields, rows) = plan_and_execute(&self.ctx, sql, self.max_rows).await?;
        Ok(vec![query_response(fields, rows)])
    }
}

// ── extended query（tokio-postgres/psycopg3/JDBC 默认路径）──

/// Parse 阶段产物：原文 + plan 得到的结果 schema（Describe 直接回它，不重复 plan）。
#[derive(Clone)]
pub(crate) struct PksPrepared {
    sql: String,
    fields: Arc<Vec<FieldInfo>>,
}

struct PksQueryParser {
    ctx: Arc<PksSessionContext>,
}

#[async_trait]
impl QueryParser for PksQueryParser {
    type Statement = PksPrepared;

    async fn parse_sql<C>(
        &self,
        _client: &C,
        sql: &str,
        _types: &[Option<PgType>],
    ) -> PgWireResult<Self::Statement>
    where
        C: pgwire::api::ClientInfo + Unpin + Send + Sync,
    {
        classify_read_only(sql)?;
        // plan-only（不执行）：与 PG Parse 语义对齐（analyze 拿目标列）
        let df = principal_context::scope_with_auth(
            Some(Principal::super_admin("pgwire")),
            None,
            self.ctx.sql_dataframe(sql),
        )
        .await
        .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("plan failed: {e}")))?;
        let schema = Arc::new(df.schema().as_arrow().clone());
        let fields = schema_to_field_infos(&schema);
        Ok(PksPrepared {
            sql: sql.to_string(),
            fields,
        })
    }

    fn get_parameter_types(&self, stmt: &Self::Statement) -> PgWireResult<Vec<PgType>> {
        // v1 参数化 = Bind 参数文本代入（do_query 的 substitute_placeholders），
        // 执行引擎侧无真参数类型；但 Parse→ParameterDescription 必须如实申报
        // 占位符数量——驱动（lib/pq/pgjdbc）按此校验 Bind 参数个数，申报 0 而
        // Bind 带 n 会直接被拒（go_e2e 发现：got 1 parameters but the
        // statement requires 0）。类型全报 Text（PG 最低公分母；实际解码在
        // substitute_placeholders 按 Bind 格式分流 text/binary）。
        let n = count_placeholders(&stmt.sql);
        Ok(vec![PgType::TEXT; n])
    }

    fn get_result_schema(
        &self,
        stmt: &Self::Statement,
        _column_format: Option<&Format>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(stmt.fields.as_ref().clone())
    }
}

struct PksExtendedQueryHandler {
    ctx: Arc<PksSessionContext>,
    max_rows: usize,
}

#[async_trait]
impl ExtendedQueryHandler for PksExtendedQueryHandler {
    type Statement = PksPrepared;
    type QueryParser = PksQueryParser;

    fn query_parser(&self) -> Arc<Self::QueryParser> {
        Arc::new(PksQueryParser {
            ctx: Arc::clone(&self.ctx),
        })
    }

    async fn do_query<C>(
        &self,
        _client: &mut C,
        portal: &Portal<PksPrepared>,
        _max_rows: usize,
    ) -> PgWireResult<Response>
    where
        C: pgwire::api::ClientInfo
            + pgwire::api::ClientPortalStore
            + futures::Sink<pgwire::messages::PgWireBackendMessage>
            + Unpin
            + Send
            + Sync,
        C::PortalStore: pgwire::api::store::PortalStore<Statement = PksPrepared>,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as futures::Sink<pgwire::messages::PgWireBackendMessage>>::Error>,
    {
        // Bind 参数代入：v1 只读面无参数化执行引擎（DataFusion 侧不吃 wire 参数），
        // 把 portal.parameters（Bind 帧带来的值）按 $N 占位符代入。
        // 修复前直接重执行原 SQL → 任何驱动的参数化查询（psycopg %s / JDBC ?）
        // 全挂 "Placeholder '$1' was not provided a value"（psycopg_e2e 发现）。
        // 参数格式按 portal.parameter_format 区分（psycopg int/float 默认 binary）。
        let binary = matches!(
            portal.parameter_format,
            pgwire::api::portal::Format::UnifiedBinary
        );
        let sql = substitute_placeholders(
            &portal.statement.statement.sql,
            &portal.parameters,
            binary,
        );
        let (fields, rows) = plan_and_execute(&self.ctx, &sql, self.max_rows).await?;
        Ok(query_response(fields, rows))
    }
}

/// 统计 SQL 里的 `$N` 占位符个数（= 最大 N；PG 规定占位符编号从 1 连续）。
/// 字符串字面量内的 `$` 不算（'...' 跳过）。
fn count_placeholders(sql: &str) -> usize {
    let mut max = 0usize;
    let mut in_str = false;
    let bytes: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            '\'' => in_str = !in_str,
            '$' if !in_str && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() => {
                let mut j = i + 1;
                let mut n = 0usize;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    n = n * 10 + bytes[j].to_digit(10).unwrap() as usize;
                    j += 1;
                }
                max = max.max(n);
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    max
}

/// 把 `$1`、`$2`… 占位符替换为 Bind 参数的字面量。
///
/// Bind 参数格式由 portal.parameter_format 决定：
/// - `UnifiedText`：值即 PG 文本表示（int "1"、bool "t"、float "1.5"）
/// - `UnifiedBinary`/`Individual`：PG 二进制编码（psycopg 对 int/float 默认
///   binary——实测 `WHERE id = %s` 传 `(1,)` 时字节为大端 i64）
///
/// 本函数按二进制启发式解码：长度 2/4/8 的纯数值大端、长度 1 的 bool 单字节、
/// 其余按 UTF-8 文本。数值与 bool 解码为裸字面量（不加引号），文本加引号
/// 转义（单引号/反斜杠翻倍）。NULL 参数（None）→ `NULL`。
///
/// 注：v1 文本代入方案（pgwire 面只读 SELECT，代入面窄）；参数类型感知
/// 依赖长度启发式——pgwire 0.40 的 get_parameter_types 返回空（v1 限制），
/// 无法拿到 OID 做精确解码，长度启发式覆盖 int2/int4/int8/float4/float8/bool/
/// text 的 PG 标准二进制宽度。
fn substitute_placeholders(
    sql: &str,
    params: &[Option<::bytes::Bytes>],
    binary: bool,
) -> String {
    if params.is_empty() {
        return sql.to_string();
    }
    let mut out = sql.to_string();
    // 从大到小替换（防 $1 被 $11 的前缀误命中）
    for (i, p) in params.iter().enumerate().rev() {
        let literal = match p {
            None => "NULL".to_string(),
            Some(b) if binary => decode_binary_literal(b),
            Some(b) => {
                let text = String::from_utf8_lossy(b);
                let escaped = text.replace('\\', "\\\\").replace('\'', "''");
                format!("'{escaped}'")
            }
        };
        out = out.replace(&format!("${}", i + 1), &literal);
    }
    out
}

/// PG 二进制格式参数 → SQL 字面量（长度启发式，见 substitute_placeholders 文档）。
fn decode_binary_literal(b: &[u8]) -> String {
    match b.len() {
        // bool：单字节 0x01/0x00（PG 二进制 bool）
        1 if b[0] == 0 || b[0] == 1 => (b[0] == 1).to_string(),
        // int2（i16 大端）
        2 => i16::from_be_bytes([b[0], b[1]]).to_string(),
        // int4（i32 大端）——与 float4 宽度同，数值上下文按 int 解
        //（float4 参数驱动极少单独用；若值是合法 int 字面量且语义为列比较，
        //  Arrow 会做 int→float 隐式提升，安全）
        4 => i32::from_be_bytes([b[0], b[1], b[2], b[3]]).to_string(),
        // int8（i64 大端）——psycopg int 参数主路径
        8 => {
            // 先按 i64；若驱动传的是 float8（IEEE 大端），i64 解释会是天文数字
            // 仍可被 Arrow cast 回 float——但更稳：检测 float8 可读域直接解 float
            let v = i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            let f = f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            // float8 的有限域若解释成 i64 超出 ±2^53 之外且 float 解释是"整齐"值
            //（如 1.5/-0.125），优先 float 字面量
            if v.abs() > (1i64 << 53) && f.is_finite() && f != 0.0 && (f * 1e6).fract() == 0.0 {
                format!("{f}")
            } else {
                v.to_string()
            }
        }
        // 其余（text/varchar/bytea 不会走 binary 启发式——驱动对文本类用文本格式）：
        // 按 UTF-8 文本转义
        _ => {
            let text = String::from_utf8_lossy(b);
            let escaped = text.replace('\\', "\\\\").replace('\'', "''");
            format!("'{escaped}'")
        }
    }
}
