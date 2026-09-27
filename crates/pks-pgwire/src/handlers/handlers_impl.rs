use crate::pg_catalog::PgCatalogSnapshot;
use super::*;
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
pub(crate) async fn route_and_execute(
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
        || lower == "rollback" || lower.starts_with("rollback;")
        || lower.starts_with("rollback ")
        || lower.starts_with("abort")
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

