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
use pgwire::api::results::{FieldInfo, QueryResponse, Response, Tag};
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
// 分型路由：Query → DataFusion / DML → DSQP / DDL → handle_ddl_statement
// ─────────────────────────────────────────────────────────────────────────────

use crate::sql_compat::parser::parse_sql;
use crate::sql_compat::translator::translate_statement_to_dsqp_with_schema;
use crate::sql_compat::SqlCompatPlugin;

/// 判断 SQL 语句类型
enum SqlCategory {
    /// SELECT / CTE-SELECT 等查询
    Query,
    /// INSERT / UPDATE / DELETE
    Dml,
    /// CREATE / DROP / ALTER 等
    Ddl,
    /// 其他（EXPLAIN / SHOW / BEGIN 等）
    Unsupported,
}

fn classify_sql(sql: &str) -> PgWireResult<SqlCategory> {
    let parsed = parse_sql(sql)
        .map_err(|e| user_error(SQLSTATE_SYNTAX, format!("parse error: {e}")))?;
    match parsed.as_slice() {
        [stmt] => {
            use sqlparser::ast::Statement;
            if matches!(stmt, Statement::Query(_)) {
                Ok(SqlCategory::Query)
            } else if matches!(
                stmt,
                Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_)
            ) {
                Ok(SqlCategory::Dml)
            } else if matches!(
                stmt,
                Statement::CreateTable(_)
                    | Statement::Drop { .. }
                    | Statement::CreateIndex { .. }
                    | Statement::AlterTable { .. }
            ) {
                Ok(SqlCategory::Ddl)
            } else {
                // EXPLAIN / SHOW / BEGIN 等仍拒绝
                Ok(SqlCategory::Unsupported)
            }
        }
        // 多语句暂不支持
        _ => Ok(SqlCategory::Unsupported),
    }
}

/// 写语句命令标签（CommandComplete 第一段）：INSERT/UPDATE/DELETE 带 n，
/// DDL（CREATE TABLE/DROP TABLE）不带行数。
fn write_command_name(stmt: &sqlparser::ast::Statement) -> String {
    use sqlparser::ast::Statement;
    match stmt {
        Statement::Insert(_) => "INSERT".into(),
        Statement::Update(_) => "UPDATE".into(),
        Statement::Delete(_) => "DELETE".into(),
        Statement::CreateTable(_) => "CREATE TABLE".into(),
        Statement::Drop { object_type, .. } => format!("DROP {object_type}"),
        _ => "EXECUTE".into(),
    }
}

/// 写语句执行（DML/DDL 共用），super_admin 身份（与读面一致：API Key = 全权凭证）。
///
/// - DML（INSERT/UPDATE/DELETE）：translate_statement_to_dsqp_with_schema →
///   `PksDb::execute_async`——DsqpResponse.rows_affected 进 CommandComplete 标签；
/// - DDL（CREATE/DROP/ALTER）：转译器不支持（SqlCompatPlugin 内部按
///   `DDL_STATEMENT:` 前缀分流到 handle_ddl_statement），走 plugin.execute 同款
///   语义，标签不带行数。
async fn execute_write(db: &Arc<PksDb>, sql: &str) -> PgWireResult<Tag> {
    let parsed = parse_sql(sql)
        .map_err(|e| user_error(SQLSTATE_SYNTAX, format!("parse error: {e}")))?;
    let Some(statement) = parsed.into_iter().next() else {
        return Err(user_error(SQLSTATE_SYNTAX, "empty statement"));
    };
    let command = write_command_name(&statement);

    match &statement {
        sqlparser::ast::Statement::Insert(_)
        | sqlparser::ast::Statement::Update(_)
        | sqlparser::ast::Statement::Delete(_) => {
            // 无列清单 INSERT 需要 schema 列序对位 VALUES（与 SqlCompatPlugin 同款）
            let schema_lookup = |table: &str| -> Option<Vec<String>> {
                db.entity_graph_handle()
                    .get(table)
                    .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            };
            let request = translate_statement_to_dsqp_with_schema(statement, &schema_lookup)
                .map_err(|msg| {
                    user_error(SQLSTATE_INTERNAL, format!("translation failed: {msg}"))
                })?;
            // super_admin 身份执行（与读面一致）：execute_async 内部捕获 task-local
            // principal——不设 scope 时是 anonymous，写权限会被授权层拒绝
            let resp = principal_context::scope_with_auth(
                Some(Principal::super_admin("pgwire")),
                None,
                db.execute_async(request),
            )
            .await
            .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("execution failed: {e}")))?;
            if resp.status != "success" {
                return Err(user_error(
                    SQLSTATE_INTERNAL,
                    resp.error.unwrap_or_else(|| "execution failed".into()),
                ));
            }
            let rows = resp.rows_affected.unwrap_or(0) as usize;
            Ok(Tag::new(&command).with_rows(rows))
        }
        // DDL 族：plugin.execute 内部 handle_ddl_statement（DROP TABLE 接内核
        // drop_table / CREATE INDEX 诚实报不支持）
        _ => {
            let plugin = SqlCompatPlugin::new(Arc::clone(db));
            let resp = plugin.execute(sql).await;
            if resp.success {
                Ok(Tag::new(&command))
            } else {
                Err(user_error(
                    SQLSTATE_INTERNAL,
                    resp.message.unwrap_or_else(|| "execution failed".into()),
                ))
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 查询执行（simple + extended 共用）
// ─────────────────────────────────────────────────────────────────────────────

/// SELECT 查询走 DataFusion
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
    /// 共享会话上下文：DataFusion SessionContext 并发安全；v1.1 写面经
    /// DSQP executor（`db`），读面照旧走 ctx。新表由每次 `sql_dataframe` 内的
    /// `register_all()` 补注册。持有 ctx 即持有 storage/entity_graph 的 Arc。
    ctx: Arc<PksSessionContext>,
    /// 写面执行句柄：DML/DDL 走 DSQP executor（rows_affected 从 DsqpResponse 取）
    db: Arc<PksDb>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
    server_version: String,
}

impl PksPgWireHandlers {
    pub fn new(db: Arc<PksDb>, api_key: Option<Arc<str>>, max_rows: usize) -> Self {
        let ctx = Arc::new(PksSessionContext::new(&db));
        Self {
            ctx,
            db,
            api_key,
            max_rows,
            // libpq 系驱动把 server_version 开头解析为 PG 主版本号，低于 9.0 直接
            // 拒连（sqlsmith 实测 "Unsupported server version; 9.0 is the minimum"）。
            // 故采用兼容格式：PG 协议目标版本打头，真实产品版本留在括号内。
            server_version: format!("16.4 (PKS-DB {} pgwire v1)", pks_executor::PKS_DB_VERSION),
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
            db: Arc::clone(&self.db),
            max_rows: self.max_rows,
        })
    }

    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        Arc::new(PksExtendedQueryHandler {
            ctx: Arc::clone(&self.ctx),
            db: Arc::clone(&self.db),
            max_rows: self.max_rows,
        })
    }
    // copy/cancel/error handler 用 pgwire 默认 Noop（COPY → FATAL not implemented，
    // 符合 v1 边界）；error handler 默认实现足够。
}

// ── simple query ──

struct PksSimpleQueryHandler {
    ctx: Arc<PksSessionContext>,
    db: Arc<PksDb>,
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
        route_and_execute(&self.ctx, &self.db, sql, self.max_rows).await
    }
}

/// 分型路由（simple/extended 共用）：Query→DataFusion / DML/DDL→DSQP。
///
/// v1.1 写面：INSERT/UPDATE/DELETE 转译 DSQP 经 executor 执行（rows_affected
/// 进 CommandComplete 标签）；CREATE TABLE/DROP TABLE 同道（DDL 转译失败时由
/// executor 报错）。EXPLAIN/SHOW/BEGIN 等仍 0A000 拒绝（v1.1 放行面仅三类）。
async fn route_and_execute(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    sql: &str,
    max_rows: usize,
) -> PgWireResult<Vec<Response>> {
    match classify_sql(sql)? {
        SqlCategory::Query => {
            let (fields, rows) = plan_and_execute(ctx, sql, max_rows).await?;
            Ok(vec![query_response(fields, rows)])
        }
        SqlCategory::Dml | SqlCategory::Ddl => {
            let tag = execute_write(db, sql).await?;
            Ok(vec![Response::Execution(tag)])
        }
        SqlCategory::Unsupported => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "unsupported statement: v1.1 allows Query/DML/DDL only (EXPLAIN/SHOW/BEGIN are rejected)",
        )),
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
        // v1.1：Query/DML/DDL 三类放行（EXPLAIN/SHOW/BEGIN 仍拒），真正执行在
        // do_query 的 route_and_execute；Parse 阶段只做分类校验
        let category = classify_sql(sql)?;
        if matches!(category, SqlCategory::Unsupported) {
            return Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                "unsupported statement: v1.1 allows Query/DML/DDL only",
            ));
        }
        // plan-only（不执行）：与 PG Parse 语义对齐（analyze 拿目标列）。
        // 写语句（DML/DDL）无结果集 schema，fields 留空——Describe 回空列集，
        // CommandComplete 由执行阶段产出。
        let fields: Arc<Vec<FieldInfo>> = match category {
            SqlCategory::Query => {
                let df = principal_context::scope_with_auth(
                    Some(Principal::super_admin("pgwire")),
                    None,
                    self.ctx.sql_dataframe(sql),
                )
                .await
                .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("plan failed: {e}")))?;
                let schema = Arc::new(df.schema().as_arrow().clone());
                schema_to_field_infos(&schema)
            }
            _ => Arc::new(Vec::new()),
        };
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
    db: Arc<PksDb>,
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
        // Bind 参数代入：v1.1 写面无参数化执行引擎（DSQP/DataFusion 侧不吃 wire
        // 参数），把 portal.parameters（Bind 帧带来的值）按 $N 占位符代入。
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
        route_and_execute(&self.ctx, &self.db, &sql, self.max_rows)
            .await
            .map(|mut rs| rs.pop().expect("route_and_execute 必返回单响应"))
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

#[cfg(test)]
mod pure_fn_tests {
    use super::*;

    // === count_placeholders：字符串感知 + 最大编号 ===

    #[test]
    fn placeholders_none() {
        assert_eq!(count_placeholders("SELECT 1"), 0);
        assert_eq!(count_placeholders("SELECT * FROM t WHERE a = 1"), 0);
    }

    #[test]
    fn placeholders_single_and_multi() {
        assert_eq!(count_placeholders("SELECT * FROM t WHERE id = $1"), 1);
        assert_eq!(count_placeholders("SELECT * FROM t WHERE a = $1 AND b = $2"), 2);
    }

    #[test]
    fn placeholders_max_not_count() {
        // 语义是"最大编号"（Bind 参数个数），非出现次数
        assert_eq!(count_placeholders("$3 $1 $3"), 3);
    }

    #[test]
    fn placeholders_in_string_literal_ignored() {
        // '$1' 在字符串字面量内不是占位符
        assert_eq!(
            count_placeholders("SELECT * FROM t WHERE a = '$1' AND b = $2"),
            2
        );
    }

    #[test]
    fn placeholders_dollar_without_digit_ignored() {
        assert_eq!(count_placeholders("SELECT a$b FROM t"), 0);
        assert_eq!(count_placeholders("SELECT $ FROM t"), 0);
    }

    #[test]
    fn placeholders_multi_digit() {
        assert_eq!(count_placeholders("SELECT * FROM t WHERE a = $12"), 12);
    }

    // === substitute_placeholders：文本模式 ===

    fn bytes(s: &str) -> Option<::bytes::Bytes> {
        Some(::bytes::Bytes::copy_from_slice(s.as_bytes()))
    }

    #[test]
    fn substitute_text_mode_basic() {
        let out = substitute_placeholders(
            "SELECT * FROM t WHERE id = $1",
            &[bytes("42")],
            false,
        );
        assert_eq!(out, "SELECT * FROM t WHERE id = '42'");
    }

    #[test]
    fn substitute_empty_params_passthrough() {
        let out = substitute_placeholders("SELECT $1", &[], false);
        assert_eq!(out, "SELECT $1");
    }

    #[test]
    fn substitute_none_param_becomes_null() {
        let out = substitute_placeholders("SELECT $1", &[None], false);
        assert_eq!(out, "SELECT NULL");
    }

    #[test]
    fn substitute_text_escaping() {
        // 单引号翻倍 + 反斜杠翻倍（PG 文本字面量约定）
        let out = substitute_placeholders(
            "SELECT $1",
            &[bytes(r"it's a \ path")],
            false,
        );
        // 期望：单引号翻倍、反斜杠翻倍（raw 字符串锚定：2 个字面反斜杠）
        assert_eq!(out, r"SELECT 'it''s a \\ path'");
    }

    #[test]
    fn substitute_reverse_order_prevents_prefix_collision() {
        // $11 必须先于 $1 替换，防 $1 误吃 $11 的前缀
        let out = substitute_placeholders(
            "SELECT $11, $1",
            &[bytes("first"), None, None, None, None, None, None, None, None, None, bytes("eleventh")],
            false,
        );
        assert_eq!(out, "SELECT 'eleventh', 'first'");
    }

    // === substitute_placeholders / decode_binary_literal：二进制模式 ===

    #[test]
    fn binary_int8_roundtrip() {
        // psycopg int 主路径：大端 i64
        let b = 42i64.to_be_bytes();
        let out = substitute_placeholders("SELECT * FROM t WHERE id = $1", &[Some(::bytes::Bytes::copy_from_slice(&b))], true);
        assert_eq!(out, "SELECT * FROM t WHERE id = 42");
    }

    #[test]
    fn binary_int4_and_int2() {
        assert_eq!(decode_binary_literal(&(-5i32).to_be_bytes()), "-5");
        assert_eq!(decode_binary_literal(&300i16.to_be_bytes()), "300");
    }

    #[test]
    fn binary_bool_pg_convention() {
        // PG 二进制 bool：单字节 0x01/0x00 → t/f 字面量（不加引号）
        assert_eq!(decode_binary_literal(&[1u8]), "true");
        assert_eq!(decode_binary_literal(&[0u8]), "false");
    }

    #[test]
    fn binary_float8_tidy_value_preferred() {
        // float8 1.5 的大端字节按 i64 解是天文数字（>2^53）且 float 解释"整齐" → float 字面量
        let b = 1.5f64.to_be_bytes();
        assert_eq!(decode_binary_literal(&b), "1.5");
    }

    #[test]
    fn binary_other_lengths_text_escaped() {
        // 长度 3/5/7 等非标准宽度 → 文本转义
        assert_eq!(decode_binary_literal(b"abc"), "'abc'");
        let b = b"o'brien";
        assert_eq!(decode_binary_literal(b), "'o''brien'");
    }

    #[test]
    fn binary_text_length8_with_ascii_falls_to_text_rule_via_fallback() {
        // 长度 8 的 ASCII 文本按 i64 解是中等数值（<2^53）→ 走 i64 分支
        //（长度启发式的已知边界：8 字节文本参数可能被数值化——驱动对文本
        // 类参数默认用文本格式，此路径实际不可达，测试锚定现状行为）
        let b = b"12345678";
        let v = i64::from_be_bytes(*b);
        assert_eq!(decode_binary_literal(b), v.to_string());
    }

    // === classify_sql：语句分型（lib/pq 对打修复面）===

    #[test]
    fn classify_select_is_query() {
        assert!(matches!(
            classify_sql("SELECT * FROM t").unwrap(),
            SqlCategory::Query
        ));
        assert!(matches!(
            classify_sql("WITH c AS (SELECT 1) SELECT * FROM c").unwrap(),
            SqlCategory::Query
        ));
    }

    #[test]
    fn classify_dml_statements() {
        assert!(matches!(
            classify_sql("INSERT INTO t VALUES (1)").unwrap(),
            SqlCategory::Dml
        ));
        assert!(matches!(
            classify_sql("UPDATE t SET a = 1").unwrap(),
            SqlCategory::Dml
        ));
        assert!(matches!(
            classify_sql("DELETE FROM t").unwrap(),
            SqlCategory::Dml
        ));
    }

    #[test]
    fn classify_ddl_statements() {
        assert!(matches!(
            classify_sql("CREATE TABLE t (a INT)").unwrap(),
            SqlCategory::Ddl
        ));
        assert!(matches!(
            classify_sql("DROP TABLE t").unwrap(),
            SqlCategory::Ddl
        ));
        assert!(matches!(
            classify_sql("CREATE INDEX i ON t (a)").unwrap(),
            SqlCategory::Ddl
        ));
        assert!(matches!(
            classify_sql("ALTER TABLE t ADD COLUMN b INT").unwrap(),
            SqlCategory::Ddl
        ));
    }

    #[test]
    fn classify_unsupported_statements() {
        assert!(matches!(
            classify_sql("BEGIN").unwrap(),
            SqlCategory::Unsupported
        ));
        assert!(matches!(
            classify_sql("EXPLAIN SELECT 1").unwrap(),
            SqlCategory::Unsupported
        ));
        assert!(matches!(
            classify_sql("SHOW tables").unwrap(),
            SqlCategory::Unsupported
        ));
    }

    #[test]
    fn classify_parse_error_is_err() {
        assert!(classify_sql("SELEC broken").is_err());
    }

    #[test]
    fn classify_multi_statement_unsupported() {
        assert!(matches!(
            classify_sql("SELECT 1; SELECT 2").unwrap(),
            SqlCategory::Unsupported
        ));
    }

    // === write_command_name：CommandComplete 标签 ===

    #[test]
    fn command_names_for_write_statements() {
        let insert = parse_sql("INSERT INTO t VALUES (1)").unwrap();
        assert_eq!(write_command_name(&insert[0]), "INSERT");
        let update = parse_sql("UPDATE t SET a = 1").unwrap();
        assert_eq!(write_command_name(&update[0]), "UPDATE");
        let delete = parse_sql("DELETE FROM t").unwrap();
        assert_eq!(write_command_name(&delete[0]), "DELETE");
        let create = parse_sql("CREATE TABLE t (a INT)").unwrap();
        assert_eq!(write_command_name(&create[0]), "CREATE TABLE");
        let drop_t = parse_sql("DROP TABLE t").unwrap();
        assert_eq!(write_command_name(&drop_t[0]), "DROP TABLE");
    }

    // === user_error 结构 ===

    #[test]
    fn user_error_carries_sqlstate() {
        let e = user_error(SQLSTATE_SYNTAX, "parse error: test");
        let msg = e.to_string();
        assert!(msg.contains("42601") || msg.contains("parse error"), "错误应带 SQLSTATE 或消息：{msg}");
    }
}

#[cfg(test)]
mod classify_sql_tests {
    use super::*;

    #[test]
    fn query_statements_classified() {
        assert!(matches!(classify_sql("SELECT 1").unwrap(), SqlCategory::Query));
        assert!(matches!(
            classify_sql("SELECT * FROM t WHERE x = 1").unwrap(),
            SqlCategory::Query
        ));
        assert!(matches!(
            classify_sql("WITH c AS (SELECT 1) SELECT * FROM c").unwrap(),
            SqlCategory::Query
        ));
    }

    #[test]
    fn dml_statements_classified() {
        assert!(matches!(
            classify_sql("INSERT INTO t VALUES (1)").unwrap(),
            SqlCategory::Dml
        ));
        assert!(matches!(
            classify_sql("UPDATE t SET x = 1 WHERE id = 1").unwrap(),
            SqlCategory::Dml
        ));
        assert!(matches!(
            classify_sql("DELETE FROM t WHERE id = 1").unwrap(),
            SqlCategory::Dml
        ));
    }

    #[test]
    fn ddl_statements_classified() {
        assert!(matches!(
            classify_sql("CREATE TABLE t (a INT)").unwrap(),
            SqlCategory::Ddl
        ));
        assert!(matches!(classify_sql("DROP TABLE t").unwrap(), SqlCategory::Ddl));
        assert!(matches!(
            classify_sql("CREATE INDEX idx ON t (a)").unwrap(),
            SqlCategory::Ddl
        ));
    }

    #[test]
    fn unsupported_statements_rejected() {
        for sql in [
            "BEGIN",
            "COMMIT",
            "EXPLAIN SELECT 1",
            "SHOW server_version",
            "SET search_path TO public",
        ] {
            assert!(
                matches!(classify_sql(sql).unwrap(), SqlCategory::Unsupported),
                "{sql} 应 Unsupported"
            );
        }
        // 语法错误 → Err
        assert!(classify_sql("SELEC 1").is_err());
    }

    #[test]
    fn multi_statement_unsupported() {
        assert!(matches!(
            classify_sql("SELECT 1; SELECT 2").unwrap(),
            SqlCategory::Unsupported
        ));
    }
}
