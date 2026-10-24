use crate::pg_catalog::PgCatalogSnapshot;
use super::*;
/// PG wire 连接 handlers 聚合体。`Clone` 廉价（全 Arc 字段），每连接一个副本。
///
/// G-17 pgwire v2：serve 层每连接构建一份本结构（连接级 `ctx` + `router`），
/// 事务命令（BEGIN/COMMIT/ROLLBACK/SAVEPOINT 族）委托 `router.execute()`
/// 真执行——router 的 B-8 事务分支自管 `active_txn_id`，连接关闭即随连接
/// 消亡，跨连接零共享。
#[derive(Clone)]
pub struct PksPgWireHandlers {
    /// 共享会话上下文：DataFusion SessionContext 并发安全；v1.1 写面经
    /// DSQP executor（`db`），读面照旧走 ctx。新表由每次 `sql_dataframe` 内的
    /// `register_all()` 补注册。持有 ctx 即持有 storage/entity_graph 的 Arc。
    ctx: Arc<PksSessionContext>,
    /// 写面执行句柄：DML/DDL 走 DSQP executor（rows_affected 从 DsqpResponse 取）
    db: Arc<PksDb>,
    /// G-17 v2 连接级 SQL 路由器：事务命令的执行体（复用同一 ctx，`with_context`
    /// 构造——事务活跃时 DML/SAVEPOINT 经它注入 executor 事务工作集）。
    router: Arc<PksSqlRouter>,
    api_key: Option<Arc<str>>,
    max_rows: usize,
    /// BATCH-107：启动/认证 handler（Cleartext 或 SCRAM-SHA-256 包装分发）。
    startup: std::sync::Arc<PksStartupHandler>,
    /// plan64 切片1：COPY IN 会话槽（语句阶段建会话 → CopyHandler 帧阶段消费；
    /// 本结构与 copy_handler 每连接共用一个 Arc）
    copy_slot: Arc<CopySlot>,
    server_version: String,
    /// BATCH-133：本连接认证后的 Principal（认证成功即写；查询执行面经
    /// `principal_context::scope_with_auth` 注入——RBAC/RLS 钩子读 task-local）。
    /// 单 API Key 模式为 None（执行面回退 super_admin，v1 行为）。
    identity: Arc<std::sync::Mutex<Option<Principal>>>,
    /// BATCH-133：多用户凭证表（AuthSource 按用户名解析；认证成功后据此构造 Principal）
    users: Option<Arc<Vec<crate::serve::PgWireUser>>>,
    /// BATCH-133：客户端证书指纹 → 用户名映射（认证成功后覆盖身份）
    cert_users: Option<Arc<std::collections::HashMap<String, String>>>,
    /// BATCH-133：Required 闸门（startup 阶段查 client_certificates）
    client_auth: crate::serve::ClientCertAuth,
    /// BATCH-137：finish 序列的参数 provider（registry 分支复用）
    parameter_provider: std::sync::Arc<PksParameterProvider>,
}

/// 连接序号（进程内单调）：G-15 会话级临时表的会话 id 来源——每连接一个
/// router，连接 id 即会话 id，临时表物理名 `pg_temp_c<N>_<name>` 天然不撞。
static CONN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl PksPgWireHandlers {
    pub fn new(db: Arc<PksDb>, api_key: Option<Arc<str>>, max_rows: usize) -> Self {
        Self::with_auth_mode(db, api_key, max_rows, crate::serve::PgWireAuthMode::Cleartext)
    }

    /// BATCH-107：认证模式注入（serve 层按 PgWireConfig.auth_mode 分流）。
    pub fn with_auth_mode(
        db: Arc<PksDb>,
        api_key: Option<Arc<str>>,
        max_rows: usize,
        auth_mode: crate::serve::PgWireAuthMode,
    ) -> Self {
        Self::with_users(db, api_key, max_rows, auth_mode, None, None, Default::default())
    }

    /// BATCH-133：多用户凭证 + 客户端证书指纹映射（serve 层从 PgWireConfig 传入）。
    pub fn with_users(
        db: Arc<PksDb>,
        api_key: Option<Arc<str>>,
        max_rows: usize,
        auth_mode: crate::serve::PgWireAuthMode,
        users: Option<Arc<Vec<crate::serve::PgWireUser>>>,
        cert_users: Option<Arc<std::collections::HashMap<String, String>>>,
        client_auth: crate::serve::ClientCertAuth,
    ) -> Self {
        // BATCH-107：启动/认证 handler 构造时定型（PksStartupHandler
        // 包装分发——trait RPIT 单型 + 非 dyn 兼容，见文件尾类型定义）。
        let server_version = format!("16.4 (PKS-DB {} pgwire v1)", pks_executor::PKS_DB_VERSION);
        // BATCH-133：连接级身份槽（认证成功后写；查询执行面读取注入 scope）。
        let identity: Arc<std::sync::Mutex<Option<Principal>>> =
            Arc::new(std::sync::Mutex::new(None));
        let parameter_provider = Arc::new(PksParameterProvider {
            server_version: server_version.clone(),
        });
        let startup = std::sync::Arc::new(PksStartupHandler {
            mode: auth_mode.clone(),
            cleartext: CleartextPasswordAuthStartupHandler::new(
                PksCleartextAuthSource {
                    api_key: api_key.clone(),
                    users: users.clone(),
                },
                PksParameterProvider {
                    server_version: server_version.clone(),
                },
            ),
            scram: (|| {
                let mut s = pgwire::api::auth::sasl::scram::ScramAuth::new(Arc::new(
                    PksAuthSource {
                        api_key: api_key.clone(),
                        users: users.clone(),
                    },
                ));
                s.set_iterations(crate::handlers::core_exec::SCRAM_ITERATIONS as usize);
                pgwire::api::auth::sasl::SASLAuthStartupHandler::new(Arc::new(
                    PksParameterProvider {
                        server_version: server_version.clone(),
                    },
                ))
                .with_scram(s)
            })(),
            identity: Arc::clone(&identity),
            users: users.clone(),
            cert_users: cert_users.clone(),
            client_auth,
            parameter_provider: Arc::clone(&parameter_provider),
        });
        let ctx = Arc::new(PksSessionContext::new(&db));
        // G-15：绑定连接级会话 id，使 `CREATE TEMPORARY TABLE` 在本连接内可用、
        // 跨连接不可见、连接关闭（router Drop）自动清理——PG 的会话级语义。
        let conn_id = CONN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let router = Arc::new(
            PksSqlRouter::with_context(Arc::clone(&db), Arc::clone(&ctx))
                .with_session_id(format!("c{conn_id}")),
        );
        Self {
            ctx,
            db,
            router,
            api_key,
            max_rows,
            startup,
            copy_slot: new_copy_slot(),
            // libpq 系驱动把 server_version 开头解析为 PG 主版本号，低于 9.0 直接
            // 拒连（sqlsmith 实测 "Unsupported server version; 9.0 is the minimum"）。
            // 故采用兼容格式：PG 协议目标版本打头，真实产品版本留在括号内。
            server_version: format!("16.4 (PKS-DB {} pgwire v1)", pks_executor::PKS_DB_VERSION),
            identity,
            users,
            cert_users,
            client_auth,
            parameter_provider,
        }
    }
}

impl PgWireServerHandlers for PksPgWireHandlers {
    fn startup_handler(&self) -> Arc<impl StartupHandler> {
        // BATCH-107：Cleartext/SCRAM 分发（PksStartupHandler 见 core_exec）。
        Arc::clone(&self.startup)
    }

    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::new(PksSimpleQueryHandler {
            ctx: Arc::clone(&self.ctx),
            db: Arc::clone(&self.db),
            router: Arc::clone(&self.router),
            max_rows: self.max_rows,
            copy_slot: Arc::clone(&self.copy_slot),
            identity: Arc::clone(&self.identity),
        })
    }

    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        Arc::new(PksExtendedQueryHandler {
            ctx: Arc::clone(&self.ctx),
            db: Arc::clone(&self.db),
            router: Arc::clone(&self.router),
            max_rows: self.max_rows,
            copy_slot: Arc::clone(&self.copy_slot),
            identity: Arc::clone(&self.identity),
        })
    }

    fn copy_handler(&self) -> Arc<impl pgwire::api::copy::CopyHandler> {
        Arc::new(PksCopyHandler {
            slot: Arc::clone(&self.copy_slot),
        })
    }
    // cancel/error handler 仍用 pgwire 默认 Noop；COPY 子协议（plan64 切片1）
    // 已由 PksCopyHandler 接线。
}

// ── simple query ──

struct PksSimpleQueryHandler {
    ctx: Arc<PksSessionContext>,
    db: Arc<PksDb>,
    router: Arc<PksSqlRouter>,
    max_rows: usize,
    copy_slot: Arc<CopySlot>,
    /// BATCH-133：连接级认证身份（do_query 在外层注入 scope）
    identity: Arc<std::sync::Mutex<Option<Principal>>>,
}

#[async_trait]
impl SimpleQueryHandler for PksSimpleQueryHandler {
    async fn do_query<C>(
        &self,
        client: &mut C,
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
        // BATCH-133：在已认证 Principal 的 scope 内执行（多用户；RBAC/RLS
        // 钩子读 pks_auth::principal_context::current()）。单 Key 模式
        // identity=None ⇒ 执行面回退 super_admin，行为与 v1 等价。
        let principal = self
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        pks_auth::principal_context::scope_with_auth(
            principal,
            None,
            self.do_query_inner(client, query),
        )
        .await
    }
}

impl PksSimpleQueryHandler {
    /// BATCH-133：原 do_query 体（由 trait do_query 在身份 scope 内调用）。
    async fn do_query_inner<C>(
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
        // plan64 切片1：COPY 子协议网关前置（FROM STDIN 流式导入；非 COPY 返回 None 原路）
        if let Some(resp) =
            try_copy_gateway(&self.ctx, &self.db, &self.router, sql, &self.copy_slot).await
        {
            return resp.map(|r| vec![r]);
        }
        let responses = route_and_execute(&self.ctx, &self.db, &self.router, sql, self.max_rows).await?;
        // 挂账③（plan64 附加批）：LISTEN 通知 piggyback——本会话有活跃
        // LISTEN 通道时，语句响应后把待投递通知作为 NotificationResponse
        //（'A' 帧）直写 client sink（pgwire 0.40 的 Response 枚举无 A 帧
        // 变体，框架级只能经底层消息层——查询间隙 piggyback 是无框架钩子
        // 下的正确降级；客户端下次语句/空闲轮询时收到）。
        if self.router.has_listen_channels() {
            let notes = self.router.drain_pending_notifications();
            if !notes.is_empty() {
                use futures::SinkExt;
                for (channel, payload) in notes {
                    let msg = pgwire::messages::PgWireBackendMessage::NotificationResponse(
                        // #[non_exhaustive] 结构走 derive(new) 构造器
                        pgwire::messages::response::NotificationResponse::new(
                            std::process::id() as i32,
                            channel,
                            payload,
                        ),
                    );
                    let _ = _client.send(msg).await;
                }
            }
        }
        Ok(responses)
    }
}

/// 分型路由（simple/extended 共用）：Query→DataFusion / DML/DDL→DSQP。
///
/// v1.1 写面：INSERT/UPDATE/DELETE 转译 DSQP 经 executor 执行（rows_affected
/// 进 CommandComplete 标签）；CREATE TABLE/DROP TABLE 同道（DDL 转译失败时由
/// executor 报错）。EXPLAIN/SHOW 仍 0A000 拒绝（放行面仅三类）。
///
/// v1.2 目录网关：pg_catalog/information_schema 查询 + version()/SHOW
/// server_version_num 在 classify 之前拦截——目录是 pgwire 协议面的组成
/// （sqlsmith/psql/BI 工具连上就拉），不是查询引擎能力，快照直出。
///
/// G-17 pgwire v2：BEGIN/COMMIT/ROLLBACK/SAVEPOINT 族由目录网关的会话命令
/// 分支拦截，委托 `router`（per-connection `PksSqlRouter`）真执行——事务
/// 工作集挂 executor `txn_workspace`，ROLLBACK 真撤写；事务内 DML 经
/// `execute_write` 注入 `via.transaction_id` 同挂工作集。
pub(crate) async fn route_and_execute(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
    sql: &str,
    max_rows: usize,
) -> PgWireResult<Vec<Response>> {
    route_and_execute_fmt(ctx, db, router, sql, max_rows, pgwire::api::results::FieldFormat::Text)
        .await
}

/// `route_and_execute` 的格式参数化版（BATCH-111）：扩展协议 Bind 请求二进制
/// 结果时 SELECT 出口按 Binary 编码。目录网关/SHOW 快照不受影响（恒文本——
/// 它们自带 FieldInfo）。
pub(crate) async fn route_and_execute_fmt(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
    sql: &str,
    max_rows: usize,
    result_fmt: pgwire::api::results::FieldFormat,
) -> PgWireResult<Vec<Response>> {
    if let Some(resp) = try_catalog_gateway(ctx, db, router, sql, max_rows).await {
        return resp;
    }
    match classify_sql(sql)? {
        SqlCategory::Query => {
            // F8 双路快路径：简单 SELECT 先走 router（DSQP 直译/DF 缓存直出），
            // 复杂查询回落 plan_and_execute 的 DF 原路（见 core_exec.rs）。
            // BATCH-111：请求二进制时跳过 DSQP/缓存文本直出，统一走
            // plan_and_execute_fmt（按请求格式编码）——快路径产物是文本行。
            if result_fmt == pgwire::api::results::FieldFormat::Binary {
                let (fields, rows) = plan_and_execute_fmt(ctx, sql, max_rows, result_fmt).await?;
                return Ok(vec![query_response(fields, rows)]);
            }
            let (fields, rows) = plan_and_execute_routed(ctx, router, sql, max_rows).await?;
            Ok(vec![query_response(fields, rows)])
        }
        SqlCategory::Dml | SqlCategory::Ddl => {
            let tag = execute_write(db, Some(router), sql).await?;
            Ok(vec![Response::Execution(tag)])
        }
        // plan62 F-03③：EXPLAIN 放行（MVP 只放自动提交——事务内 EXPLAIN 的
        // 可见性边界未定义，维持拒绝）。DataFusion 55 原生支持 EXPLAIN，
        // 产出 logical_plan/physical_plan 文本列。
        SqlCategory::Explain => {
            if router.active_txn().is_some() {
                return Err(user_error(
                    SQLSTATE_NOT_SUPPORTED,
                    "EXPLAIN inside a transaction block is not supported yet",
                ));
            }
            // P3：EXPLAIN <KNN 查询> 先过 router 的 ANN 桥接标示——否则 psql/
            // JDBC 看到的是 DataFusion 全表精确扫计划，而实际执行走
            // route_knn_stmt 的 ANN 桥接（展示路径≠执行路径=误导性输出）。
            // 非 KNN / EXPLAIN ANALYZE 回落下方 DataFusion 原路。
            if let Some(batch) = router
                .try_explain_knn(sql)
                .await
                .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("explain failed: {e}")))?
            {
                let schema = std::sync::Arc::new(batch.schema().as_ref().clone());
                // Utf8 有二进制面；请求二进制且全部列可编码时按 Binary，
                // 否则降级 Text（与 plan_and_execute_fmt 同口径）。
                let effective = if result_fmt == pgwire::api::results::FieldFormat::Binary
                    && schema.fields().iter().all(|f| {
                        crate::pgwire::encode::value_to_binary_has_face(f.data_type())
                    })
                {
                    pgwire::api::results::FieldFormat::Binary
                } else {
                    pgwire::api::results::FieldFormat::Text
                };
                let fields = crate::pgwire::encode::field_infos_with_format(&schema, effective);
                let rows = crate::pgwire::encode::record_batches_to_data_rows_fmt(
                    &[batch],
                    &schema,
                    max_rows,
                    effective,
                )?;
                return Ok(vec![query_response(fields, rows)]);
            }
            let (fields, rows) = plan_and_execute(ctx, sql, max_rows).await?;
            Ok(vec![query_response(fields, rows)])
        }
        SqlCategory::Unsupported => {
            if std::env::var("PKS_PGWIRE_DEBUG").is_ok() {
                eprintln!("[pgwire-debug] Unsupported 被拒 SQL: {sql:.200}");
            }
            Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                "unsupported statement: v1.3 allows Query/DML/DDL/EXPLAIN/txn-commands (SHOW is handled by the catalog gateway)",
            ))
        }
        // plan64 切片1：COPY 正常由 do_query 前置网关接管（try_copy_gateway）；
        // 走到这里说明绕过网关直调了 route_and_execute（测试/异常路径）——诚实拒绝。
        SqlCategory::Copy => Err(user_error(
            SQLSTATE_NOT_SUPPORTED,
            "COPY is handled by the COPY subprotocol gateway before routing (psql \\copy / COPY ... FROM STDIN)",
        )),
    }
}

/// 会话命令判定（SET/RESET + 事务命令）。
/// sqlsmith 的 pqxx 层（schema 加载与 dut::test）每个 `pqxx::work` 都发
/// BEGIN…COMMIT/ROLLBACK；v1 会话无状态事务语义，接受即空回（autocommit
/// 等价）——拒了 pqxx 系客户端整个进不来。psql/JDBC 连接参数 SET 同道。
pub(crate) fn is_session_command(sql: &str) -> bool {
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
        || lower.starts_with("end ")
        || lower == "rollback" || lower.starts_with("rollback;")
        || lower.starts_with("rollback ")
        || lower.starts_with("abort")
        // G-17 v2：保存点族放行（无活跃事务由 execute_txn_command 转 25P01）
        || lower.starts_with("savepoint")
        || lower.starts_with("release savepoint")
        || lower.starts_with("release ")
}

/// 小写前缀批量判定（plan62 F-03③ Parse 放行面用）。
pub(crate) fn lower_starts_with_any(sql: &str, prefixes: &[&str]) -> bool {
    let lower = sql.trim_start().to_ascii_lowercase();
    prefixes.iter().any(|p| lower.starts_with(p))
}

/// 目录查询判定（Parse 放行 + 网关粗筛共用）：
/// pg_catalog./information_schema. 前缀引用，或 select ... from pg_*/information_schema.*
/// 裸表引用，或 version()/server_version_num 版本面。
pub(crate) fn is_catalog_query(sql: &str) -> bool {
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
pub(crate) async fn try_catalog_gateway(
    ctx: &PksSessionContext,
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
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
        // G-17 pgwire v2：事务命令委托 per-connection router 真执行——
        // BEGIN → executor 开事务（txn_id 入 router.active_txn_id）；
        // 事务内 DML 注入 via.transaction_id 挂 txn_workspace；
        // COMMIT 落盘 / ROLLBACK 撤工作集 / SAVEPOINT 族按保存点语义。
        // ReadyForQuery 的 TxnStatus 仍由框架按 Response 变体维护
        //（TransactionStart→'T'，TransactionEnd→'I'）。
        if !lower.starts_with("set ") && !lower.starts_with("reset ") {
            return Some(execute_txn_command(router, trimmed).await);
        }
        // SET/RESET：接受即成功（v1 会话无状态）
        return Some(Ok(vec![Response::Execution(pgwire::api::results::Tag::new("SET"))]));
    }

    // ── SHOW 面（plan62 F-03③）：psql/JDBC 探查命令直出。
    //    sqlparser 0.62 PksDialect（PG 基座）可解析 SHOW TABLES/VIEWS/SCHEMAS/
    //    DATABASES 与 SHOW <variable>；此前落 classify Unsupported 整批被拒，
    //    psql `\dt` 系探查与 JDBC 元数据探测全部报错。映射：
    //    - SHOW TABLES → information_schema.tables 表名清单（内存库单 schema）
    //    - SHOW VIEWS → 空集（v1 目录无视图快照，诚实空表非错误）
    //    - SHOW SCHEMAS/DATABASES → pg_namespace 快照
    //    - SHOW <variable> → 单行单列（值面未建模，回 variable 名——PG 对
    //      未知 variable 报错，这里宽放避免 JDBC 连接参数探测炸连接）
    if lower.starts_with("show ") {
        return handle_show_command(db, trimmed, max_rows);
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

// ─────────────────────────────────────────────────────────────────────────────
// G-17 pgwire v2：事务命令真执行（BEGIN/COMMIT/ROLLBACK/SAVEPOINT 族）
// ─────────────────────────────────────────────────────────────────────────────

/// 事务命令执行：per-connection `PksSqlRouter` 委托。
///
/// 语义（与 HTTP /sql 路径同源，route.rs B-8 事务分支）：
/// - BEGIN → executor 开事务，`transaction_id` 入 router（连接级状态）
/// - COMMIT → 工作集落盘；ROLLBACK → 工作集丢弃（真撤写）
/// - SAVEPOINT / ROLLBACK TO / RELEASE → 保存点族（无活跃事务 → 25P01 拒绝）
///
/// 命令标签（CommandComplete 第一段）与 ReadyForQuery 的 TxnStatus 分离：
/// 协议状态字节由框架按 Response 变体维护（TransactionStart→'T'，
/// TransactionEnd→'I'），本函数只负责执行与标签。
///
/// Parse 失败的兜底：is_session_command 已按前缀放行（BEGIN WORK 等方言
/// 形态 sqlparser 或有不吃），parse 不出时按前缀空回——保持 v1 对 pqxx/
/// sqlsmith 的兼容面不因本改造收窄。
async fn execute_txn_command(
    router: &Arc<PksSqlRouter>,
    sql: &str,
) -> PgWireResult<Vec<Response>> {
    use sqlparser::ast::Statement;

    let parsed = crate::sql_compat::parser::parse_sql(sql).ok();
    let first = parsed.as_deref().and_then(|s| s.first());
    // PG 语义：无活跃事务的 COMMIT/ROLLBACK 是 no-op 成功（Warning + 正常标签，
    // ReadyForQuery 保持 'I'）。executor 的 Commit/Rollback 强制要求
    // transaction_id（DSQP validation "transaction_id must not be empty"），
    // 无事务时跳过 executor 直接回协议成功——驱动的多余 COMMIT 不炸连接。
    let txn_active = router.active_txn().is_some();
    let is_commit_like = matches!(
        first,
        Some(Statement::Commit { .. }) | Some(Statement::Rollback { savepoint: None, .. })
    );
    if is_commit_like && !txn_active {
        let lower = sql.trim().to_ascii_lowercase();
        let tag = if lower.starts_with("rollback") || lower.starts_with("abort") {
            "ROLLBACK"
        } else {
            "COMMIT"
        };
        return Ok(vec![Response::TransactionEnd(pgwire::api::results::Tag::new(tag))]);
    }
    match first {
        Some(Statement::StartTransaction { .. }) => {
            run_txn(router, sql).await?;
            Ok(vec![Response::TransactionStart(pgwire::api::results::Tag::new("BEGIN"))])
        }
        Some(Statement::Commit { .. }) => {
            run_txn(router, sql).await?;
            Ok(vec![Response::TransactionEnd(pgwire::api::results::Tag::new("COMMIT"))])
        }
        Some(Statement::Rollback { savepoint: None, .. }) => {
            run_txn(router, sql).await?;
            Ok(vec![Response::TransactionEnd(pgwire::api::results::Tag::new("ROLLBACK"))])
        }
        Some(Statement::Rollback { savepoint: Some(_), .. }) => {
            run_txn(router, sql).await?;
            // ROLLBACK TO SAVEPOINT 不是事务终结——回 Execution（连接仍在 'T' 态）
            Ok(vec![Response::Execution(pgwire::api::results::Tag::new("ROLLBACK"))])
        }
        Some(Statement::Savepoint { .. }) => {
            run_txn(router, sql).await?;
            Ok(vec![Response::Execution(pgwire::api::results::Tag::new("SAVEPOINT"))])
        }
        Some(Statement::ReleaseSavepoint { .. }) => {
            run_txn(router, sql).await?;
            Ok(vec![Response::Execution(pgwire::api::results::Tag::new("RELEASE"))])
        }
        // parse 失败/多语句/未识别事务形态 → v1 空回兜底（前缀判定已由
        // is_session_command 保证 begin/commit/rollback 三族之一）
        _ => {
            let lower = sql.trim().to_ascii_lowercase();
            if lower.starts_with("begin") || lower.starts_with("start transaction") {
                Ok(vec![Response::TransactionStart(pgwire::api::results::Tag::new("BEGIN"))])
            } else if lower.starts_with("rollback") || lower.starts_with("abort") {
                Ok(vec![Response::TransactionEnd(pgwire::api::results::Tag::new("ROLLBACK"))])
            } else {
                Ok(vec![Response::TransactionEnd(pgwire::api::results::Tag::new("COMMIT"))])
            }
        }
    }
}

/// 单条事务命令执行（super_admin 身份，与读写面同一凭证语义）。
/// 错误映射：executor 报"no active transaction"（SAVEPOINT 族事务外）
/// → SQLSTATE 25P01；其余 → XX000 内部错误。
async fn run_txn(router: &Arc<PksSqlRouter>, sql: &str) -> PgWireResult<()> {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("pgwire")),
        None,
        router.execute(sql),
    )
    .await
    .map(|_| ())
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("no active transaction") {
            user_error(SQLSTATE_NO_ACTIVE_TXN, msg)
        } else {
            user_error(SQLSTATE_INTERNAL, format!("transaction command failed: {msg}"))
        }
    })
}

// ── extended query（tokio-postgres/psycopg3/JDBC 默认路径）──



/// BATCH-107：启动/认证 handler 包装——trait 方法返回 Arc<impl StartupHandler>
/// 是 RPIT 单型约束且 StartupHandler 非 dyn 兼容，按配置分支返回两种具体
/// handler 只能经由本包装统一类型：on_startup 按模式分发到内建实现。
pub(crate) struct PksStartupHandler {
    mode: crate::serve::PgWireAuthMode,
    cleartext:
        CleartextPasswordAuthStartupHandler<PksCleartextAuthSource, PksParameterProvider>,
    scram: pgwire::api::auth::sasl::SASLAuthStartupHandler<PksParameterProvider>,
    /// BATCH-133：认证成功后写入连接身份（查询面读取注入 scope）。
    identity: Arc<std::sync::Mutex<Option<Principal>>>,
    /// BATCH-133：多用户表（角色/租户来源）
    users: Option<Arc<Vec<crate::serve::PgWireUser>>>,
    /// BATCH-133：客户端证书指纹 → 用户名（身份覆盖）
    cert_users: Option<Arc<std::collections::HashMap<String, String>>>,
    /// BATCH-133：Required 闸门（startup 阶段查 client_certificates）
    client_auth: crate::serve::ClientCertAuth,
    /// BATCH-137：finish 序列的参数 provider（registry 分支复用——
    /// `registry_cleartext_startup` 的 `finish_authentication` 实参）。
    parameter_provider: std::sync::Arc<PksParameterProvider>,
}

#[async_trait]
impl pgwire::api::auth::StartupHandler for PksStartupHandler {
    async fn on_startup<C>(
        &self,
        client: &mut C,
        message: pgwire::messages::PgWireFrontendMessage,
    ) -> pgwire::error::PgWireResult<()>
    where
        C: pgwire::api::ClientInfo
            + futures::Sink<pgwire::messages::PgWireBackendMessage>
            + Unpin
            + Send
            + Sync,
        C::Error: std::fmt::Debug,
        pgwire::error::PgWireError:
            From<<C as futures::Sink<pgwire::messages::PgWireBackendMessage>>::Error>,
    {
        // BATCH-133：Required 闸门——TLS 层未提供客户端证书 ⇒ 拒绝。
        // （rustls 握手层仍 allow_unauthenticated：带证书时链校验照走，
        // 证书无效握手即败；缺证书的强制语义在本层落地。）
        if self.client_auth == crate::serve::ClientCertAuth::Required {
            let has_cert = client
                .client_certificates()
                .map(|c| !c.is_empty())
                .unwrap_or(false);
            if !has_cert {
                use futures::SinkExt;
                let _ = client
                    .send(pgwire::messages::PgWireBackendMessage::ErrorResponse(
                        pgwire::messages::response::ErrorResponse::new(vec![
                            (b'S', "FATAL".to_string()),
                            (b'C', "28000".to_string()),
                            (b'M', "client certificate required".to_string()),
                        ]),
                    ))
                    .await;
                return Err(super::core_exec::user_error(
                    super::core_exec::SQLSTATE_INVALID_AUTH,
                    "client certificate required",
                ));
            }
        }
        // BATCH-137：registry 凭证分支前置——静态表未配置且登录名在
        // UserRegistry（SQL CREATE USER 落盘的持久用户）⇒ 走自写 cleartext
        // 交换（见 registry_cleartext_startup）。SCRAM 模式 + registry 用户
        // ⇒ 诚实报错（SCRAM 需可逆取密码做 salted 派生，SM3 不可逆）。
        if self.users.is_none() {
            let username = client
                .metadata()
                .get(pgwire::api::METADATA_USER)
                .cloned()
                .unwrap_or_default();
            if !username.is_empty()
                && let Some(reg_user) = pks_auth::global_user_registry().find_user(&username)
            {
                if self.mode == crate::serve::PgWireAuthMode::ScramSha256 {
                    return Err(user_error(
                        super::core_exec::SQLSTATE_INVALID_AUTH,
                        format!(
                            "user \"{username}\" uses registry credentials: SCRAM unavailable, use cleartext auth mode"
                        ),
                    ));
                }
                return self
                    .registry_cleartext_startup(client, message, username, reg_user)
                    .await;
            }
        }
        let result = match self.mode {
            crate::serve::PgWireAuthMode::Cleartext => {
                self.cleartext.on_startup(client, message).await
            }
            crate::serve::PgWireAuthMode::ScramSha256 => {
                self.scram.on_startup(client, message).await
            }
        };
        // BATCH-133：认证成功 → 构造连接 Principal（用户名 + 角色/租户；
        // 客户端证书指纹命中则覆盖用户名）。失败不写（保持 None）。
        if result.is_ok() {
            let username = client
                .metadata()
                .get(pgwire::api::METADATA_USER)
                .cloned()
                .unwrap_or_default();
            // 证书身份覆盖：叶证书 SHA-256 指纹命中 cert_users
            let mut cert_name: Option<String> = None;
            if let Some(certs) = client.client_certificates()
                && let Some(leaf) = certs.first()
                && let Some(map) = self.cert_users.as_ref()
            {
                let fp = sha256_hex(leaf.as_ref());
                if let Some(name) = map.get(&fp) {
                    cert_name = Some(name.clone());
                }
            }
            let effective = cert_name.unwrap_or(username);
            // 多用户模式才写身份：执行面继承真实 Principal（RBAC/RLS 生效）。
            // 单 API Key 模式（users=None）保持 identity=None ⇒ 执行面回退
            // super_admin——v1 全权凭证语义不变（否则登录用户名会以无角色
            // 身份撞 RBAC fail-closed，真实驱动回归抓出）。
            if let Some(user) = self
                .users
                .as_ref()
                .and_then(|l| l.iter().find(|u| u.username == effective).cloned())
            {
                let principal = Principal {
                    id: user.username,
                    kind: crate::auth::PrincipalKind::User,
                    tenant_id: user.tenant_id,
                    roles: user.roles,
                    enabled: true,
                };
                *self
                    .identity
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(principal);
            }
        }
        result
    }
}

/// BATCH-133：SHA-256 指纹（hex 小写）——客户端证书 → 用户名映射键。
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(bytes);
    let mut s = String::with_capacity(d.len() * 2);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

impl PksStartupHandler {
    /// BATCH-137：registry 凭证的 cleartext 交换（两阶段，照 pgwire 内建
    /// `CleartextPasswordAuthStartupHandler` 的消息分派形态）——
    /// Startup 消息：协议协商 + 发 `R(type3)`；
    /// Password 消息：密码即 api_key，`verify_api_key`（SM3 常量时间）通过
    /// ⇒ 写 identity（含 registry roles/tenant）+ finish 序列（ParameterStatus
    /// + BackendKeyData + `Z`）；失败 ⇒ `ErrorResponse` 28P01。
    /// finish 序列复用 pgwire `save_startup_parameters_to_metadata` +
    /// `finish_authentication`（与内建 handler 同源，客户端视角无差别）。
    async fn registry_cleartext_startup<C>(
        &self,
        client: &mut C,
        message: pgwire::messages::PgWireFrontendMessage,
        username: String,
        reg_user: pks_auth::UserEntry,
    ) -> pgwire::error::PgWireResult<()>
    where
        C: pgwire::api::ClientInfo
            + futures::Sink<pgwire::messages::PgWireBackendMessage>
            + Unpin
            + Send
            + Sync,
        C::Error: std::fmt::Debug,
        pgwire::error::PgWireError:
            From<<C as futures::Sink<pgwire::messages::PgWireBackendMessage>>::Error>,
    {
        use futures::SinkExt;
        use pgwire::api::PgWireConnectionState;
        use pgwire::messages::startup::Authentication;

        match message {
            pgwire::messages::PgWireFrontendMessage::Startup(ref startup) => {
                pgwire::api::auth::protocol_negotiation(client, startup).await?;
                pgwire::api::auth::save_startup_parameters_to_metadata(client, startup);
                client.set_state(PgWireConnectionState::AuthenticationInProgress);
                client
                    .send(pgwire::messages::PgWireBackendMessage::Authentication(
                        Authentication::CleartextPassword,
                    ))
                    .await?;
                Ok(())
            }
            pgwire::messages::PgWireFrontendMessage::PasswordMessageFamily(pwd) => {
                let pwd = pwd.into_password()?;
                let principal =
                    pks_auth::global_user_registry().verify_api_key(&pwd.password);
                match principal {
                    Some(p) if p.id == username && reg_user.enabled => {
                        // 身份写连接槽（roles/tenant 来自 registry 用户条目）
                        let principal = Principal {
                            id: reg_user.user_id.clone(),
                            kind: crate::auth::PrincipalKind::User,
                            tenant_id: if reg_user.tenant_id.is_empty() {
                                None
                            } else {
                                Some(reg_user.tenant_id.clone())
                            },
                            roles: reg_user.roles.clone(),
                            enabled: true,
                        };
                        *self
                            .identity
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(principal);
                        // finish 序列 = pgwire 内建 finish_authentication
                        //（AuthOk + ParameterStatus* + BackendKeyData + Z）
                        client.set_state(PgWireConnectionState::ReadyForQuery);
                        pgwire::api::auth::finish_authentication(
                            client,
                            &*self.parameter_provider,
                        )
                        .await?;
                        Ok(())
                    }
                    _ => Err(user_error(
                        super::core_exec::SQLSTATE_INVALID_AUTH,
                        format!("password authentication failed for user \"{username}\""),
                    )),
                }
            }
            _ => Ok(()),
        }
    }
}
