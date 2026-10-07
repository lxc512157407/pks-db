use super::*;
pub(crate) const SQLSTATE_SYNTAX: &str = "42601";
/// SQLSTATE：feature not supported（v1 只读边界）
pub(crate) const SQLSTATE_NOT_SUPPORTED: &str = "0A000";
/// SQLSTATE：internal error
pub(crate) const SQLSTATE_INTERNAL: &str = "XX000";
/// SQLSTATE：invalid password / 认证失败
pub(crate) const SQLSTATE_INVALID_AUTH: &str = "28P01";
/// SQLSTATE：事务外使用 SAVEPOINT 族（G-17 v2，PG 附录 A）
pub(crate) const SQLSTATE_NO_ACTIVE_TXN: &str = "25P01";

pub(crate) fn user_error(sqlstate: &str, message: impl Into<String>) -> PgWireError {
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
pub(crate) struct PksAuthSource {
    pub(crate) api_key: Option<Arc<str>>,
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
pub(crate) struct PksParameterProvider {
    pub(crate) server_version: String,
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
pub(crate) enum SqlCategory {
    /// SELECT / CTE-SELECT 等查询
    Query,
    /// INSERT / UPDATE / DELETE
    Dml,
    /// CREATE / DROP / ALTER 等
    Ddl,
    /// 其他（EXPLAIN / SHOW / BEGIN 等）
    Unsupported,
}

pub(crate) fn classify_sql(sql: &str) -> PgWireResult<SqlCategory> {
    let parsed = parse_sql(sql)
        .map_err(|e| user_error(SQLSTATE_SYNTAX, format!("parse error: {e}")))?;
    match parsed.as_slice() {
        [stmt] => {
            use sqlparser::ast::Statement;
            if matches!(stmt, Statement::Query(_)) {
                Ok(SqlCategory::Query)
            } else if matches!(
                stmt,
                Statement::Insert(_)
                    | Statement::Update(_)
                    | Statement::Delete(_)
                    | Statement::Merge(_)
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
pub(crate) fn write_command_name(stmt: &sqlparser::ast::Statement) -> String {
    use sqlparser::ast::Statement;
    match stmt {
        Statement::Insert(_) => "INSERT".into(),
        Statement::Update(_) => "UPDATE".into(),
        Statement::Delete(_) => "DELETE".into(),
        Statement::Merge(_) => "MERGE".into(),
        Statement::CreateTable(_) => "CREATE TABLE".into(),
        Statement::Drop { object_type, .. } => format!("DROP {object_type}"),
        _ => "EXECUTE".into(),
    }
}

/// 写语句执行（DML/DDL 共用），super_admin 身份（与读面一致：API Key = 全权凭证）。
///
/// - DML（INSERT/UPDATE/DELETE）：translate_statement_to_dsqp_with_schema →
///   `PksDb::execute_async`——DsqpResponse.rows_affected 进 CommandComplete 标签；
///   G-17 v2：`router` 存在且事务活跃时（per-connection router 的
///   `active_txn()` 非 None），注入 `via.transaction_id` 把写缓冲挂到 executor
///   `txn_workspace`——ROLLBACK 真撤写、COMMIT 落盘（与 route.rs:2237 同款语义）；
/// - DDL（CREATE/DROP/ALTER）：转译器不支持（SqlCompatPlugin 内部按
///   `DDL_STATEMENT:` 前缀分流到 handle_ddl_statement），走 plugin.execute 同款
///   语义，标签不带行数。DDL 不进事务工作集（v1 语义：事务内 DDL 即时生效，
///   ROLLBACK 不撤 DDL——诚实注记）。
pub(crate) async fn execute_write(
    db: &Arc<PksDb>,
    router: Option<&PksSqlRouter>,
    sql: &str,
) -> PgWireResult<Tag> {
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
            let mut request = translate_statement_to_dsqp_with_schema(statement, &schema_lookup)
                .map_err(|msg| {
                    user_error(SQLSTATE_INTERNAL, format!("translation failed: {msg}"))
                })?;
            // G-17 v2：事务活跃 → 写缓冲挂事务工作集（B-8 语义同 route.rs）
            if let Some(txn) = router.and_then(|r| r.active_txn()) {
                request.via.insert("transaction_id".into(), txn);
            }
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
pub(crate) async fn plan_and_execute(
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

pub(crate) fn query_response(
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

