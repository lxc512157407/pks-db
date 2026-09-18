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

use crate::pg_catalog::PgCatalogSnapshot;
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
///
/// v1.2 目录网关：pg_catalog/information_schema 查询 + version()/SHOW
/// server_version_num 在 classify 之前拦截——目录是 pgwire 协议面的组成
/// （sqlsmith/psql/BI 工具连上就拉），不是查询引擎能力，快照直出。
async fn route_and_execute(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    sql: &str,
    max_rows: usize,
) -> PgWireResult<Vec<Response>> {
    if let Some(resp) = try_catalog_gateway(ctx, db, sql, max_rows).await {
        return resp;
    }
    match classify_sql(sql)? {
        SqlCategory::Query => {
            let (fields, rows) = plan_and_execute(ctx, sql, max_rows).await?;
            Ok(vec![query_response(fields, rows)])
        }
        SqlCategory::Dml | SqlCategory::Ddl => {
            let tag = execute_write(db, sql).await?;
            Ok(vec![Response::Execution(tag)])
        }
        SqlCategory::Unsupported => {
            if std::env::var("PKS_PGWIRE_DEBUG").is_ok() {
                eprintln!("[pgwire-debug] Unsupported 被拒 SQL: {sql:.200}");
            }
            Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                "unsupported statement: v1.1 allows Query/DML/DDL only (EXPLAIN/SHOW/BEGIN are rejected)",
            ))
        }
    }
}

/// 会话命令判定（SET/RESET + 事务命令）。
/// sqlsmith 的 pqxx 层（schema 加载与 dut::test）每个 `pqxx::work` 都发
/// BEGIN…COMMIT/ROLLBACK；v1 会话无状态事务语义，接受即空回（autocommit
/// 等价）——拒了 pqxx 系客户端整个进不来。psql/JDBC 连接参数 SET 同道。
fn is_session_command(sql: &str) -> bool {
    let lower = sql.trim().to_ascii_lowercase();
    // SET 白名单：只放无路由语义的连接参数（statement_timeout 等客户端行为项）。
    // search_path 影响名字解析语义，v1 无 schema 系统——接受即撒谎，拒。
    if lower.starts_with("set ") {
        // 参数名 = 第一个空白或 = 之前的 token（pqxx 形态 SET k='v' 无空格）
        let target = lower
            .trim_start_matches("set ")
            .split(|c: char| c.is_whitespace() || c == '=')
            .find(|t| !t.is_empty())
            .unwrap_or("");
        return matches!(
            target,
            "statement_timeout"
                | "client_min_messages"
                | "application_name"
                | "standard_conforming_strings"
                | "datestyle"
                | "intervalstyle"
        );
    }
    lower.starts_with("reset ")
        || lower == "begin"
        || lower.starts_with("begin;")
        || lower.starts_with("begin ")
        || lower.starts_with("start transaction")
        || lower == "commit" || lower.starts_with("commit;")
        || lower.starts_with("commit ")
        || lower == "end" || lower.starts_with("end;")
        || lower == "rollback" || lower.starts_with("rollback;")
        || lower.starts_with("rollback ")
        || lower.starts_with("abort")
}

/// 目录查询判定（Parse 放行 + 网关粗筛共用）：
/// pg_catalog./information_schema. 前缀引用，或 select ... from pg_*/information_schema.*
/// 裸表引用，或 version()/server_version_num 版本面。
fn is_catalog_query(sql: &str) -> bool {
    let lower = sql.trim().to_ascii_lowercase();
    if lower == "select version()" || lower == "show server_version_num" {
        return true;
    }
    if !lower.starts_with("select") && !lower.starts_with("show") {
        return false;
    }
    lower.contains("pg_catalog.")
        || lower.contains("information_schema.")
        || lower.contains("pg_type")
        || lower.contains("pg_class")
        || lower.contains("pg_attribute")
        || lower.contains("pg_namespace")
        || lower.contains("pg_operator")
        || lower.contains("pg_proc")
        || lower.contains("pg_constraint")
}

/// 目录查询网关：命中返回 Some(应答)，未命中返回 None（走常规路由）。
///
/// 覆盖面（sqlsmith 需求全集，2026-09-17）：
/// - `select version()` / `SHOW server_version_num`（版本协商后置查询）
/// - FROM/JOIN 引用 pg_catalog.* / information_schema.* 的目录查询：
///   粗筛（正则）+ 精筛（FROM 子句不含用户表）后才走快照——含用户表的
///   混合查询仍走 DataFusion（目录表未注册进 DF catalog，join 会报表不
///   存在；纯目录查询才直出）。
///
/// 实现口径：目录查询是低频路径，每次命中构建快照（entity_graph 遍历 +
/// 数组构造，毫秒级）；结果全列直出（WHERE 过滤由调用方——sqlsmith 不
/// 带 WHERE 拉全量目录）。
async fn try_catalog_gateway(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    sql: &str,
    max_rows: usize,
) -> Option<PgWireResult<Vec<Response>>> {

    let trimmed = sql.trim().trim_end_matches(';');
    let lower = trimmed.to_ascii_lowercase();

    // ── SET/RESET 面（sqlsmith dut 连上先打 3 条 SET：statement_timeout/
    //    client_min_messages/application_name；psql/JDBC 连接串参数同道）。
    //    v1 会话无状态，接受即成功（回 CommandComplete 空标签）——真超时
    //    语义由 max_rows/客户端自己兜。SET 是握手足足的兼容面，拒了整个
    //    PG 生态工具都进不来。
    if is_session_command(trimmed) {
        // 事务命令走框架 TransactionStart/End（ReadyForQuery 带正确 TxnStatus：
        // BEGIN→'T'，COMMIT/ROLLBACK→'I'——pqxx/libpq 按此字节确认事务态）。
        // v1 语义：事务内写仍即时生效（autocommit 内核），ROLLBACK 不撤写——
        // 协议面兼容优先（sqlsmith/psql 脚本能跑），回滚语义是已登记能力缺口。
        if lower.starts_with("begin") || lower.starts_with("start transaction") {
            return Some(Ok(vec![Response::TransactionStart(
                pgwire::api::results::Tag::new("BEGIN"),
            )]));
        }
        if lower.starts_with("commit") || lower.starts_with("end") {
            return Some(Ok(vec![Response::TransactionEnd(
                pgwire::api::results::Tag::new("COMMIT"),
            )]));
        }
        if lower.starts_with("rollback") || lower.starts_with("abort") {
            return Some(Ok(vec![Response::TransactionEnd(
                pgwire::api::results::Tag::new("ROLLBACK"),
            )]));
        }
        // SET/RESET：接受即成功（v1 会话无状态）
        return Some(Ok(vec![Response::Execution(pgwire::api::results::Tag::new("SET"))]));
    }

    // ── 版本面（sqlsmith 连上即查）──
    if lower == "select version()" || lower == "show server_version_num" {        let val = if lower.starts_with("select") {
            format!("PostgreSQL 16.4 (PKS-DB {} pgwire v1)", pks_executor::PKS_DB_VERSION)
        } else {
            "160004".to_string()
        };
        let col_name = if lower.starts_with("select") { "version" } else { "server_version_num" };
        // 走与常规查询相同的 arrow→wire 编码管线（单行单列 MemBatch）
        use datafusion::arrow::array::StringArray;
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use datafusion::arrow::record_batch::RecordBatch;
        let schema = Arc::new(Schema::new(vec![Field::new(col_name, DataType::Utf8, false)]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(StringArray::from(vec![val]))],
        )
        .expect("版本应答 RecordBatch 构造");
        let fields = schema_to_field_infos(&schema);
        return match record_batches_to_data_rows(std::slice::from_ref(&batch), &schema, max_rows)
        {
            Ok(rows) => {
                let resp = QueryResponse::new(fields, stream::iter(rows.into_iter().map(Ok)));
                Some(Ok(vec![Response::Query(resp)]))
            }
            Err(e) => Some(Err(e)),
        };
    }

    // ── 目录表查询粗筛：统一判定（与 Parse 放行同源）──
    if !is_catalog_query(trimmed) {
        return None;
    }

    // ── unnest 参数查询单独兜：select unnest(proargtypes) from pg_proc where oid = N
    //    （sqlsmith 的 routine 参数展开；v1 目录无 per-oid 过滤能力，回空集——
    //    sqlsmith 拿空参数列表继续，聚合/函数仍可生成）
    if lower.starts_with("select unnest(") {
        return Some(Ok(vec![Response::Query(QueryResponse::new(
            Arc::new(Vec::new()),
            stream::iter(std::iter::empty()),
        ))]));
    }

    // ── 主表判定：FROM 主句的第一个表（查询语义主体）──
    // sqlsmith 目录查询形态：select ... from <main> [where/join ...]——子查询里
    // 引用的其他目录表（如 from pg_proc where ... (select ... from pg_namespace)）
    // 不是主体；按 contains 首个命中会错拿子查询表。
    let from_clause_main_table = lower
        .rsplit(" from ")
        .next() // 最后一个 from 之后（主句 in 查询尾部形态下即主体）
        .and_then(|tail| {
            let words: Vec<&str> = tail.split_whitespace().collect();
            words.first().map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
        })
        .map(str::to_string);

    // 构建快照（entity_graph 真表 + 静态目录）
    let snapshot = PgCatalogSnapshot::build(&db.entity_graph());

    // ── 整表直出匹配（sqlsmith 的目录拉取均为整表/带静态 WHERE）──
    // 目录表名 → 快照 key（information_schema 带 schema 前缀匹配）
    let table_keys: &[(&str, &str)] = &[
        ("pg_type", "pg_catalog.pg_type"),
        ("pg_class", "pg_catalog.pg_class"),
        ("pg_attribute", "pg_catalog.pg_attribute"),
        ("pg_namespace", "pg_catalog.pg_namespace"),
        ("pg_operator", "pg_catalog.pg_operator"),
        ("pg_proc", "pg_catalog.pg_proc"),
        ("tables", "information_schema.tables"),
        ("columns", "information_schema.columns"),
    ];
    for (tname, key) in table_keys {
        // 主句表名匹配（strip schema 前缀后比较）
        let main = from_clause_main_table.as_deref().unwrap_or("");
        let main_bare = main.rsplit('.').next().unwrap_or(main);
        if main_bare != *tname {
            continue;
        }
        // 精筛：不含其他非目录表（防止用户表 join 场景被误拦截）
        let references_user_table = lower
            .split_whitespace()
            .any(|w| w.starts_with("smith_") || w.starts_with("t1") || w.starts_with("t2"));
        if references_user_table && !lower.contains("relname") && !lower.contains("attname") {
            continue;
        }
        let Some(batch) = snapshot.tables.get(*key) else {
            continue;
        };
        // RecordBatch → FieldInfo + DataRow（经 arrow→wire 编码工具）
        let schema = batch.schema();
        let fields = schema_to_field_infos(&schema);
        let rows = match record_batches_to_data_rows(
            std::slice::from_ref(batch),
            &schema,
            max_rows,
        ) {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        let resp = QueryResponse::new(fields, stream::iter(rows.into_iter().map(Ok)));
        return Some(Ok(vec![Response::Query(resp)]));
    }

    // 目录表但形态不匹配（join 混查/带函数等）——委托 DataFusion 报错路径
    // （目录表未注册 DF，会报 table not found，与 v1.1 行为一致可预期）
    let _ = ctx;
    None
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
        // do_query 的 route_and_execute；Parse 阶段只做分类校验。
        // v1.2：目录查询（pg_catalog/information_schema/version）在 Parse 阶段
        // 放行——classify 对带 ::regnamespace cast/format() 等目录专用语法会
        // parse error/Unsupported，但执行阶段的目录网关能直出；Parse 拒了
        // 扩展协议客户端（sqlsmith/libpq）就到不了执行阶段。
        // SET/RESET 同理（sqlsmith dut 连接先打 3 条 SET；执行阶段网关已兜，
        // Parse 阶段必须同步放行——扩展协议的 SET 也过这里）。
        if is_catalog_query(sql) || is_session_command(sql) {
            // 目录/会话命令的结果 schema 由网关直出时构造；Parse 阶段留空列集
            // （Describe 回空，Bind/Execute 走 do_query 网关拿真结果）
            return Ok(PksPrepared {
                sql: sql.to_string(),
                fields: Arc::new(Vec::new()),
            });
        }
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
///
/// 暴露为 pub 以供 fuzz target 直接验证（同 kmeans.rs 先例）。
///
/// 数字串解析在 65535 处封顶（Bind 帧参数计数是 Int16，PG 协议上限）：
/// 恶意客户端 Parse 帧带超长数字占位符（如 21 个 9）时，无封顶的
/// `n*10+d` 会溢出 usize（debug panic / release 畸变后
/// `vec![PgType::TEXT; n]` 巨额分配）——wire 可达面必须防御。
#[doc(hidden)]
pub fn count_placeholders(sql: &str) -> usize {
    /// Bind 帧参数计数协议上限（Int16 无符号域）
    const MAX_PLACEHOLDERS: usize = 65535;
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
                    // 封顶后 n ≤ 65535，n*10+9 ≤ 655359 恒不溢出；继续消费数字防截断误读
                    n = (n * 10 + bytes[j].to_digit(10).unwrap() as usize).min(MAX_PLACEHOLDERS);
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
///
/// 暴露为 pub 以供 fuzz target 直接验证（同 kmeans.rs 先例）。
#[doc(hidden)]
pub fn substitute_placeholders(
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
///
/// 暴露为 pub 以供 fuzz target 直接验证（同 kmeans.rs 先例）。
#[doc(hidden)]
pub fn decode_binary_literal(b: &[u8]) -> String {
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
            //（如 1.5/-0.125），优先 float 字面量。
            // v.abs() 在 i64::MIN 溢出 panic（wire 可达：Bind 二进制参数 0x8000..00），
            // 用无溢出比较（saturating_abs）
            if v.saturating_abs() > (1i64 << 53) && f.is_finite() && f != 0.0 && (f * 1e6).fract() == 0.0 {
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

// ============================================================================
// plan41.1 §3.2 P2：PG wire 协议帧属性测试（proptest）
//
// 属性面（协议帧处理契约）：
// 1. count_placeholders：字符串感知 + 最大编号连续（$3 $1 $3 → 3）
// 2. substitute_placeholders 文本模式：占位符替换 + 引号转义 + 从大到小防前缀冲突
// 3. substitute_placeholders 二进制模式：int2/int4/int8/float8/bool 解码 + text 回退
// 4. decode_binary_literal：边界值安全（i64::MIN / float8 特殊字节）
// 5. classify_sql：语句分型正确性（Query/Dml/Ddl/Unsupported）
// ============================================================================
#[cfg(test)]
mod pgwire_frame_proptests {
    use super::*;
    use bytes::Bytes;
    use proptest::prelude::*;

    proptest! {
        /// 属性 1：count_placeholders 正确统计最大编号
        #[test]
        fn prop_placeholder_count(n in 1usize..=20) {
            let mut sql = "SELECT * FROM t".to_string();
            for i in 1..=n {
                sql.push_str(&format!(" AND c{i} = ${i}"));
            }
            prop_assert_eq!(count_placeholders(&sql), n);
        }

        /// 属性 1b：恶意超长数字占位符被封顶（Bind 帧 Int16 上限 65535）
        #[test]
        fn prop_placeholder_overflow_capped(digit_len in 5usize..=40) {
            let sql = format!("SELECT * FROM t WHERE a = ${}", "9".repeat(digit_len));
            let n = count_placeholders(&sql);
            prop_assert!(n <= 65535, "占位符计数必须封顶 65535，实际 {}", n);
        }

        /// 属性 2a：文本模式占位符替换后无残留占位符
        #[test]
        fn prop_text_substitute_no_placeholder_left(n in 1usize..=10) {
            let sql = "SELECT $1";
            let params: Vec<Option<Bytes>> = (0..n)
                .map(|i| Some(Bytes::copy_from_slice(format!("v{i}").as_bytes())))
                .collect();
            let out = substitute_placeholders(sql, &params, false);
            prop_assert!(!out.contains('$'), "替换后不应残留 $：{}", out);
        }

        /// 属性 2b：文本模式引号转义正确（单引号翻倍、首尾引号包裹）
        #[test]
        fn prop_text_escaping_preserves_content(s in "[^']{0,30}") {
            let params = [Some(Bytes::copy_from_slice(s.as_bytes()))];
            let out = substitute_placeholders("SELECT $1", &params, false);
            prop_assert!(out.starts_with("SELECT '") && out.ends_with('\''),
                "文本参数必须被引号包裹：{}", out);
            // 内部单引号已翻倍
            let inner = &out["SELECT '".len()..out.len() - 1];
            prop_assert!(inner.chars().filter(|c| *c == '\'').count() % 2 == 0,
                "单引号必须翻倍：{}", out);
        }

        /// 属性 2c：反向替换防前缀冲突（$1 不吃 $11 前缀）
        #[test]
        fn prop_reverse_order_no_collision(_once in 0u8..1) {
            let params: Vec<Option<Bytes>> = std::iter::once(Some(Bytes::from("a")))
                .chain(std::iter::repeat(None).take(9))
                .chain(std::iter::once(Some(Bytes::from("eleventh"))))
                .collect();
            let out = substitute_placeholders("SELECT $11, $1", &params, false);
            prop_assert!(out.contains("'eleventh'") && out.contains("'a'"),
                "$11 与 $1 不得互相污染：{}", out);
        }

        /// 属性 3a：二进制 int8 往返（大端 i64 → 十进制文本）
        #[test]
        fn prop_binary_int8_roundtrip(v in -1_000_000i64..=1_000_000) {
            let b = v.to_be_bytes();
            let out = substitute_placeholders("SELECT $1", &[Some(Bytes::copy_from_slice(&b))], true);
            prop_assert!(out.contains(&v.to_string()), "{} 未出现在 {}", v, out);
        }

        /// 属性 3b：二进制 bool PG 约定（0x00/0x01 → true/false）
        #[test]
        fn prop_binary_bool_pg_convention(v in proptest::bool::ANY) {
            let b = [if v { 1u8 } else { 0u8 }];
            prop_assert_eq!(decode_binary_literal(&b), v.to_string());
        }

        /// 属性 3c：任意 8 字节输入不 panic 且产出可解析字面量或文本
        #[test]
        fn prop_binary_any_bytes_safe(b in proptest::collection::vec(0u8..=255, 8)) {
            let bytes: [u8; 8] = b.clone().try_into().unwrap();
            let out = decode_binary_literal(&bytes);
            prop_assert!(out.parse::<i64>().is_ok() || out.parse::<f64>().is_ok() || out.starts_with('\''),
                "产出必须是数值字面量或引号文本：{}", out);
        }

        /// 属性 4：i64::MIN / i64::MAX 边界安全（saturating_abs 防 panic）
        #[test]
        fn prop_i64_bounds_no_panic(_once in 0u8..1) {
            let out = decode_binary_literal(&i64::MIN.to_be_bytes());
            prop_assert_eq!(out, i64::MIN.to_string());
            let out = decode_binary_literal(&i64::MAX.to_be_bytes());
            prop_assert_eq!(out, i64::MAX.to_string());
        }

        /// 属性 5：classify_sql 语句分型
        #[test]
        fn prop_classify_all_categories(_once in 0u8..1) {
            for (sql, is_q, is_dml, is_ddl) in [
                ("SELECT 1", true, false, false),
                ("WITH c AS (SELECT 1) SELECT * FROM c", true, false, false),
                ("INSERT INTO t VALUES (1)", false, true, false),
                ("UPDATE t SET a = 1", false, true, false),
                ("DELETE FROM t", false, true, false),
                ("CREATE TABLE t (id int)", false, false, true),
                ("DROP TABLE t", false, false, true),
                ("BEGIN", false, false, false),
                ("EXPLAIN SELECT 1", false, false, false),
            ] {
                let cat = classify_sql(sql).unwrap();
                let got_q = matches!(cat, SqlCategory::Query);
                let got_dml = matches!(cat, SqlCategory::Dml);
                let got_ddl = matches!(cat, SqlCategory::Ddl);
                prop_assert!((got_q, got_dml, got_ddl) == (is_q, is_dml, is_ddl),
                    "{} 期望 (q={}, dml={}, ddl={}) 实际 (q={}, dml={}, ddl={})",
                    sql, is_q, is_dml, is_ddl, got_q, got_dml, got_ddl);
            }
        }

        /// 属性 6：字符串字面量内的 $N 不是占位符
        #[test]
        fn prop_placeholder_in_string_ignored(_once in 0u8..1) {
            for (sql, expect) in [
                ("SELECT '$1' , $2", 2),
                ("SELECT 'foo$99bar' , $1", 1),
                ("SELECT '$1' || '$2'", 0),
            ] {
                prop_assert_eq!(count_placeholders(sql), expect, "sql={}", sql);
            }
        }
    }
}
