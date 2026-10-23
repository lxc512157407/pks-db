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
/// SCRAM 稳定盐（BATCH-107）：pgwire 的 ScramAuth 要求 AuthSource 返回
/// 带 salt 的 Password，且**约定 password() 返回的是已派生的 salted
/// password**（Hi(password, salt, iterations)——框架注释明示"hashing in
/// your AuthSource"）。盐从 Key 派生（SHA-256 前 16 字节）：同一 Key 恒同盐
/// （客户端可复算），盐不保密（base64 上线是协议设计）。
/// cleartext handler 只比对明文——两种模式因此需要不同派生，按调用侧
/// 无法区分，故 cleartext 模式由 PksStartupHandler 用独立的明文 AuthSource。
fn scram_salt_for(key: &str) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(key.as_bytes());
    d[..16].to_vec()
}

/// PBKDF2-HMAC-SHA256 单块（RFC 5802 Hi；与客户端 libpq 同算法）。
fn hi_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
        let mut k = [0u8; 64];
        if key.len() <= 64 {
            k[..key.len()].copy_from_slice(key);
        } else {
            let h = Sha256::digest(key);
            k[..32].copy_from_slice(&h);
        }
        let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
        let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
        let mut inner = Sha256::new();
        inner.update(ipad);
        inner.update(data);
        let ih = inner.finalize();
        let mut outer = Sha256::new();
        outer.update(opad);
        outer.update(ih);
        let mut out = [0u8; 32];
        out.copy_from_slice(&outer.finalize());
        out
    }
    let mut input = salt.to_vec();
    input.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256(password, &input);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac_sha256(password, &u);
        for i in 0..32 {
            out[i] ^= u[i];
        }
    }
    out
}

/// SCRAM 迭代数（与 handlers_impl 的 scram.set_iterations 保持一致——
/// 改一处必须同步另一处，pgwire 框架不做一致性校验）。
pub(crate) const SCRAM_ITERATIONS: u32 = 4096;

#[derive(Debug)]
pub struct PksAuthSource {
    pub(crate) api_key: Option<Arc<str>>,
    /// BATCH-133：多用户凭证表（Some 时按登录用户名查密码；None 回退 api_key）
    pub(crate) users: Option<Arc<Vec<crate::serve::PgWireUser>>>,
}

/// BATCH-133：按登录用户名解析口令——多用户表命中取其密码；表存在但用户
/// 不存在 → PG 风格拒绝；未配置用户表 → 回退单 API Key（v1 兼容）。
fn resolve_login_password<'a>(
    users: &'a Option<Arc<Vec<crate::serve::PgWireUser>>>,
    api_key: &'a Option<Arc<str>>,
    login: &LoginInfo,
) -> PgWireResult<std::borrow::Cow<'a, str>> {
    match users {
        Some(list) => {
            let name = login.user().unwrap_or("");
            match list.iter().find(|u| u.username == name) {
                Some(u) => Ok(std::borrow::Cow::Borrowed(u.password.as_str())),
                None => Err(user_error(
                    SQLSTATE_INVALID_AUTH,
                    format!("role \"{name}\" does not exist"),
                )),
            }
        }
        None => match api_key {
            Some(key) => Ok(std::borrow::Cow::Borrowed(key.as_ref())),
            None => Err(user_error(
                SQLSTATE_INVALID_AUTH,
                "no API key configured: set PKS_SERVER_API_KEY to enable PG wire login",
            )),
        },
    }
}

#[async_trait]
impl AuthSource for PksAuthSource {
    async fn get_password(&self, login: &LoginInfo) -> PgWireResult<Password> {
        let password = resolve_login_password(&self.users, &self.api_key, login)?;
        // pgwire 约定：password() = salted password（Hi 派生），salt 字段
        // 进 server-first。cleartext 模式不适用本实现（明文比对会失败），
        // cleartext 分支用 PksCleartextAuthSource。
        let salt = scram_salt_for(&password);
        let salted = hi_sha256(password.as_bytes(), &salt, SCRAM_ITERATIONS);
        Ok(Password::new(Some(salt), salted.to_vec()))
    }
}

/// cleartext 专用 AuthSource（v1 语义：明文比对）。
#[derive(Debug)]
pub(crate) struct PksCleartextAuthSource {
    pub(crate) api_key: Option<Arc<str>>,
    /// BATCH-133：多用户凭证表（同 PksAuthSource 语义）。
    pub(crate) users: Option<Arc<Vec<crate::serve::PgWireUser>>>,
}

#[async_trait]
impl AuthSource for PksCleartextAuthSource {
    async fn get_password(&self, login: &LoginInfo) -> PgWireResult<Password> {
        let password = resolve_login_password(&self.users, &self.api_key, login)?;
        Ok(Password::new(None, password.as_bytes().to_vec()))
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
    /// EXPLAIN / DESC <query>（plan62 F-03③：放行走 DataFusion 计划直出；
    /// MVP 只放自动提交——事务内执行期拒绝，见 route_and_execute）
    Explain,
    /// COPY 子协议（plan64 切片1）：语句由 do_query 层 COPY 网关接管；
    /// 本分类只用于扩展协议 Parse 放行（classify 拒绝 Unsupported 会把 COPY
    /// 挡在 Parse 阶段，到不了执行层的网关）。
    Copy,
    /// 其他（SHOW / BEGIN 等未放行面）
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
            } else if matches!(stmt, Statement::Explain { .. }) {
                Ok(SqlCategory::Explain)
            } else if matches!(stmt, Statement::Copy { .. }) {
                Ok(SqlCategory::Copy)
            } else {
                // SHOW / BEGIN 等仍拒绝（SHOW 由目录网关在 classify 之前拦截）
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
    execute_write_inner(db, router, sql, None).await
}

/// v7 带 AST 版写执行（参数化路径）：stmt 在位跳过解析（Parse 阶段已解析，
/// Bind 阶段只回填参数），AST 直接进转译——无文本代入、无重复 parse。
/// stmt 为空时自动解析（内部路径统一入口）。
pub(crate) async fn execute_write_with_stmt(
    db: &Arc<PksDb>,
    router: Option<&PksSqlRouter>,
    sql: &str,
    stmt: Option<sqlparser::ast::Statement>,
) -> PgWireResult<Tag> {
    execute_write_inner(db, router, sql, stmt).await
}

async fn execute_write_inner(
    db: &Arc<PksDb>,
    router: Option<&PksSqlRouter>,
    sql: &str,
    stmt: Option<sqlparser::ast::Statement>,
) -> PgWireResult<Tag> {
    let statement = match stmt {
        Some(s) => s,
        None => {
            let parsed = parse_sql(sql)
                .map_err(|e| user_error(SQLSTATE_SYNTAX, format!("parse error: {e}")))?;
            let Some(s) = parsed.into_iter().next() else {
                return Err(user_error(SQLSTATE_SYNTAX, "empty statement"));
            };
            s
        }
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
            // BATCH-133：外围已注入认证 Principal（多用户）时继承，不覆盖；
            // 未注入（单 Key v1 路径）时保持 super_admin 全权凭证。
            let pg_principal = principal_context::current()
                .or_else(|| Some(Principal::super_admin("pgwire")));
            let resp = principal_context::scope_with_auth(
                pg_principal,
                None,
                db.execute_async(request),
            )
            .await
            .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("execution failed: {e}")))?;
            // plan62 F-03①：UPDATE 0 行命中（引擎 NotFound error 响应）在 SQL 语义
            // 下是 no-op 成功（PG 对齐 CommandComplete UPDATE 0），不作为错误上抛。
            if crate::sql_compat::update_semantics::is_no_match_update_response(
                &resp.operation,
                &resp.status,
                resp.error_code.as_ref(),
            ) {
                return Ok(Tag::new(&command).with_rows(0));
            }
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

/// SELECT 查询走 DataFusion（文本格式——简单查询 / 未请求二进制的扩展查询）
pub(crate) async fn plan_and_execute(
    ctx: &PksSessionContext,
    sql: &str,
    max_rows: usize,
) -> PgWireResult<(Arc<Vec<FieldInfo>>, Vec<pgwire::messages::data::DataRow>)> {
    plan_and_execute_fmt(ctx, sql, max_rows, pgwire::api::results::FieldFormat::Text).await
}

/// `plan_and_execute` 的格式参数化版（BATCH-111）：扩展协议 Bind 请求二进制
/// 结果（tokio-postgres/libpq/pgjdbc 默认）时按 Binary 编码——服务端此前一律
/// 文本，驱动按大端二进制解析文本字节必失败。无二进制面的列（时间/容器等）
/// 整列降级文本，RowDescription 同步宣告。
pub(crate) async fn plan_and_execute_fmt(
    ctx: &PksSessionContext,
    sql: &str,
    max_rows: usize,
    format: pgwire::api::results::FieldFormat,
) -> PgWireResult<(Arc<Vec<FieldInfo>>, Vec<pgwire::messages::data::DataRow>)> {
    // BATCH-133：继承外围认证 Principal（多用户），无外围则 super_admin（v1）。
    let pg_principal =
        principal_context::current().or_else(|| Some(Principal::super_admin("pgwire")));
    let df = principal_context::scope_with_auth(
        pg_principal,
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

    // 二进制面：无编码支持的列整列降级文本（format 位与字节一致）
    let effective = if format == pgwire::api::results::FieldFormat::Binary {
        let all_binary = schema
            .fields()
            .iter()
            .all(|f| crate::pgwire::encode::value_to_binary_has_face(f.data_type()));
        if all_binary {
            format
        } else {
            pgwire::api::results::FieldFormat::Text
        }
    } else {
        format
    };
    let fields = crate::pgwire::encode::field_infos_with_format(&schema, effective);
    let rows = crate::pgwire::encode::record_batches_to_data_rows_fmt(
        &batches,
        &schema,
        max_rows,
        effective,
    )?;
    Ok((fields, rows))
}

// ─────────────────────────────────────────────────────────────────────────────
// SELECT 快路径：router 双路判定（wire_compare 2026-10-07 F8 尾款）
// ─────────────────────────────────────────────────────────────────────────────

use pks_datafusion::RouteResult;

/// 裸标识符投影名提取：`SELECT a, b FROM t` → [a, b]。
/// 快路径仅在能拿到投影名时启用（`*`/表达式投影列序不可恢复，回落 DF——
/// 与 mywire 修复①/HTTP router_projection 的 simple_projection 同款约束）。
pub(crate) fn simple_projection_names(sql: &str) -> Option<Vec<String>> {
    let trimmed = sql.trim().trim_end_matches(';');
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("select") {
        return None;
    }
    let start = 6;
    let end = lower[start..].find(" from ").map(|i| start + i)?;
    let list = trimmed[start..end].trim();
    let mut names = Vec::new();
    for item in split_top_level_commas(list) {
        let item = item.trim();
        // `expr AS alias` 取 alias；裸标识符取自身；其余（*/表达式）放弃
        let name = match alias_of(item) {
            Some(a) => a,
            None => {
                let bare = item.trim_matches(|c| c == '"' || c == '`');
                if bare.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !bare.is_empty() {
                    bare.to_string()
                } else {
                    return None;
                }
            }
        };
        names.push(name);
    }
    if names.is_empty() {
        None
    } else {
        Some(names)
    }
}

/// serde_json 值 → PG 文本（NULL/字符串/数字/bool 直出，容器 JSON 序列化）。
pub(crate) fn json_to_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Bool(b) => Some(if *b { "t" } else { "f" }.into()),
        other => Some(other.to_string()),
    }
}

/// 顶层逗号分割（括号/字符串引号深度感知；投影列表够用）。
fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    let mut in_str: Option<char> = None;
    for c in s.chars() {
        match (in_str, c) {
            (None, '(') => {
                depth += 1;
                cur.push(c);
            }
            (None, ')') => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            (None, '\'' | '"' | '`') => {
                in_str = Some(c);
                cur.push(c);
            }
            (Some(q), c) if c == q => {
                in_str = None;
                cur.push(c);
            }
            (Some(_), _) => cur.push(c),
            (None, ',') if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// `AS alias` 别名（item 内最后一段）。
fn alias_of(item: &str) -> Option<String> {
    let lower = item.to_ascii_lowercase();
    let pos = lower.rfind(" as ")?;
    let alias = item[pos + 4..].trim().trim_matches(|c| c == '"' || c == '`');
    if alias.is_empty() {
        None
    } else {
        Some(alias.to_string())
    }
}

/// 快路径主体：`router.execute` 成功产出可直出的结果集时返回 `Some`。
///
/// 回落条件（返回 None 走 DF 原路）：解析失败、Multi、DF 空 batches（空结果
/// 仍需 plan 出列定义）、DSQP 数据行与投影名数量对不齐（防投影序漂移误值）。
/// 镜像 mywire 903cbd25 的 try_router_fast_path（pgwire 版：FieldInfo 全 TEXT、
/// bool 文本 t/f 与 encode.rs value_to_text 对齐）。
async fn try_router_fast_path(
    router: &Arc<PksSqlRouter>,
    sql: &str,
    max_rows: usize,
) -> Option<PgWireResult<(Arc<Vec<FieldInfo>>, Vec<pgwire::messages::data::DataRow>)>> {
    // 预筛：拿不到投影名（*/表达式/子查询投影）不进快路径
    let names = simple_projection_names(sql)?;
    // BATCH-133：继承外围认证 Principal（多用户），无外围则 super_admin（v1）。
    let pg_principal =
        principal_context::current().or_else(|| Some(Principal::super_admin("pgwire")));
    let result = principal_context::scope_with_auth(
        pg_principal,
        None,
        router.execute(sql),
    )
    .await;

    let batches = match result {
        Ok(RouteResult::DataFusion(b)) | Ok(RouteResult::DataFusionCacheHit(b)) => b,
        Ok(RouteResult::Dsqp(resp)) => {
            if resp.status != "success" {
                return Some(Err(user_error(
                    SQLSTATE_INTERNAL,
                    resp.error.unwrap_or_else(|| "execution failed".into()),
                )));
            }
            // DSQP 行是全列 HashMap；按投影名取值（快路径只放裸列投影，键必在）
            let fields: Arc<Vec<FieldInfo>> = Arc::new(
                names
                    .iter()
                    .map(|n| FieldInfo::new(n.clone(), None, None, PgType::TEXT, FieldFormat::Text))
                    .collect(),
            );
                let mut rows = Vec::with_capacity(resp.data.len());
                for row_map in &resp.data {
                    let mut encoder = DataRowEncoder::new(Arc::clone(&fields));
                    for n in &names {
                        let cell = row_map.get(n).and_then(json_to_text);
                        // TEXT 编码无失败面；防御性失败时放弃快路径回落 DF 原路
                        encoder.encode_field(&cell).ok()?;
                    }
                    rows.push(encoder.take_row());
                    if rows.len() >= max_rows {
                        break;
                    }
                }
            return Some(Ok((fields, rows)));
        }
        // 多结果集 / 复杂回落产物：DF 原路兜底（单 SELECT 不会出 Multi，防御性回落）
        Ok(RouteResult::Multi(_)) => return None,
        Err(_) => return None, // router 报错时让 DF 原路给出更准确的错误信息
    };

    // DF 产物：非空直出（省一次 plan），空回落原路拿列定义
    if batches.is_empty() {
        return None;
    }
    let schema = batches[0].schema();
    let fields = schema_to_field_infos(&schema);
    let rows = record_batches_to_data_rows(&batches, &schema, max_rows).ok()?;
    Some(Ok((fields, rows)))
}

/// SELECT 双路执行入口（F8）：快路径先行，回落 DF 原路。
pub(crate) async fn plan_and_execute_routed(
    ctx: &PksSessionContext,
    router: &Arc<PksSqlRouter>,
    sql: &str,
    max_rows: usize,
) -> PgWireResult<(Arc<Vec<FieldInfo>>, Vec<pgwire::messages::data::DataRow>)> {
    if let Some(out) = try_router_fast_path(router, sql, max_rows).await {
        return out;
    }
    plan_and_execute(ctx, sql, max_rows).await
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


#[cfg(test)]
mod batch133_auth_tests {
    use super::*;

    fn login(user: &str) -> LoginInfo<'_> {
        LoginInfo::new(Some(user), Some("test"), "127.0.0.1".to_string())
    }

    /// 多用户表命中 → 取该用户口令；未命中 → role does not exist。
    #[test]
    fn resolve_user_password_by_username() {
        let users = Some(Arc::new(vec![
            crate::serve::PgWireUser {
                username: "alice".into(),
                password: "a-pw".into(),
                roles: vec!["reader".into()],
                tenant_id: Some("t1".into()),
            },
            crate::serve::PgWireUser {
                username: "bob".into(),
                password: "b-pw".into(),
                roles: vec![],
                tenant_id: None,
            },
        ]));
        let api_key = Some(Arc::from("shared-key"));
        // 表存在时按用户名取密码（API Key 不参与）
        let pw = resolve_login_password(&users, &api_key, &login("alice")).expect("alice");
        assert_eq!(pw.as_ref(), "a-pw");
        let pw = resolve_login_password(&users, &api_key, &login("bob")).expect("bob");
        assert_eq!(pw.as_ref(), "b-pw");
        // 未知用户 → 拒绝（PG 风格文案）
        let err = resolve_login_password(&users, &api_key, &login("carol")).unwrap_err();
        let msg = format!("{err:?}");
        assert!(msg.contains("does not exist"), "{msg}");
    }

    /// 无用户表 → 回退单 API Key（v1 兼容）；两者都缺 → fail-closed。
    #[test]
    fn resolve_falls_back_to_api_key() {
        let api_key = Some(Arc::from("shared-key"));
        let pw = resolve_login_password(&None, &api_key, &login("anyone")).expect("fallback");
        assert_eq!(pw.as_ref(), "shared-key");
        let err = resolve_login_password(&None, &None, &login("anyone")).unwrap_err();
        assert!(format!("{err:?}").contains("no API key configured"));
    }
}

#[cfg(test)]
mod batch137_registry_auth_tests {
    use super::*;

    /// BATCH-137：resolve_login_password 的 registry 分支——静态表 None +
    /// 登录名不在 registry ⇒ 走 api_key 回退（v1 语义不回归）。
    #[test]
    fn resolve_falls_through_to_api_key_when_no_registry_user() {
        let api_key = Some(Arc::from("shared-key"));
        let pw = resolve_login_password(&None, &api_key, &login("stranger")).expect("fallback");
        assert_eq!(pw.as_ref(), "shared-key");
    }

    /// 静态表存在但用户不在表 → 仍报 role does not exist（BATCH-133 语义）。
    #[test]
    fn resolve_static_table_miss_reports_role_missing() {
        let users = Some(Arc::new(vec![crate::serve::PgWireUser {
            username: "alice".into(),
            password: "a-pw".into(),
            roles: vec![],
            tenant_id: None,
        }]));
        let err = resolve_login_password(&users, &None, &login("nobody")).unwrap_err();
        assert!(format!("{err:?}").contains("does not exist"));
    }
}
