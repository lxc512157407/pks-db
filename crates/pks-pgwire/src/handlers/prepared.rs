use super::*;
use sqlparser::ast::Statement;
/// Parse 阶段产物：原文 + plan 得到的结果 schema（Describe 直接回它，不重复 plan）。
#[derive(Clone)]
pub(crate) struct PksPrepared {
    sql: String,
    /// v7 骨架 AST（wire_compare 2026-10-08）：Parse 阶段解析一次，
    /// N 次 Bind 克隆本 AST 回填参数——换参数不重解析。None = 解析失败
    /// 或含改写敏感形态（临时表/限定名，由 is_catalog_query 路径保证不会进
    /// 这里有值的情形受阻——两者是 Parse 放行面，执行期照旧走文本）。
    ast_skeleton: Option<Arc<Statement>>,
    fields: Arc<Vec<FieldInfo>>,
}

pub(crate) struct PksQueryParser {
    ctx: Arc<PksSessionContext>,
    /// BATCH-113：参数类型真推断用——查实体列类型（entity_graph）。
    /// Parse 阶段拿得到（handler 持有 db），比 BATCH-111 的 AST 字面量
    /// 启发（字符串字面量对端→TEXT）准确：`name = $1` 也能正确申报 TEXT。
    db: Arc<PksDb>,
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
        // v1.1：Query/DML/DDL 三类放行，真正执行在
        // do_query 的 route_and_execute；Parse 阶段只做分类校验。
        // v1.2：目录查询（pg_catalog/information_schema/version）在 Parse 阶段
        // 放行——classify 对带 ::regnamespace cast/format() 等目录专用语法会
        // parse error/Unsupported，但执行阶段的目录网关能直出；Parse 拒了
        // 扩展协议客户端（sqlsmith/libpq）就到不了执行阶段。
        // SET/RESET 同理（sqlsmith dut 连接先打 3 条 SET；执行阶段网关已兜，
        // Parse 阶段必须同步放行——扩展协议的 SET 也过这里）。
        // plan62 F-03③：SHOW/EXPLAIN 同道放行（执行阶段 SHOW 网关直出 /
        // EXPLAIN 走 DF 计划直出，事务内 EXPLAIN 执行期拒绝）。
        if is_catalog_query(sql)
            || is_session_command(sql)
            || lower_starts_with_any(sql, &["show ", "explain ", "desc ", "describe "])
        {
            // 目录/会话命令的结果 schema 由网关直出时构造；Parse 阶段留空列集
            // （Describe 回空，Bind/Execute 走 do_query 网关拿真结果）
            return Ok(PksPrepared {
                sql: sql.to_string(),
                ast_skeleton: None,
                fields: Arc::new(Vec::new()),
            });
        }
        let category = classify_sql(sql)?;
        if matches!(category, SqlCategory::Unsupported) {
            return Err(user_error(
                SQLSTATE_NOT_SUPPORTED,
                "unsupported statement: v1.1 allows Query/DML/DDL/EXPLAIN only",
            ));
        }
        // plan-only（不执行）：与 PG Parse 语义对齐（analyze 拿目标列）。
        // 写语句（DML/DDL）无结果集 schema，fields 留空——Describe 回空列集，
        // CommandComplete 由执行阶段产出。EXPLAIN/SHOW 的 schema 由执行阶段
        // 直出（Parse 留空，同目录网关口径）。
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
        // v7 骨架 AST：解析失败/多语句落 None（do_query 回退文本路径）；
        // 单条语句存骨架，Bind 阶段克隆回填——换参数零解析。
        let ast_skeleton = crate::sql_compat::parser::parse_sql(sql)
            .ok()
            .and_then(|mut v| (v.len() == 1).then(|| Arc::new(v.remove(0))));
        Ok(PksPrepared {
            sql: sql.to_string(),
            ast_skeleton,
            fields,
        })
    }

    fn get_parameter_types(&self, stmt: &Self::Statement) -> PgWireResult<Vec<PgType>> {
        // Parse→ParameterDescription 必须如实申报占位符数量——驱动（lib/pq/
        // pgjdbc/tokio-postgres）按此校验 Bind 参数个数，申报 0 而 Bind 带 n
        // 会被直接拒（go_e2e 发现：got 1 parameters but the statement requires 0）。
        //
        // 类型申报（BATCH-111 起步，BATCH-113 真推断）：真实驱动按申报类型
        // `to_sql_checked` 校验 Rust 侧值类型——全报 TEXT 时绑 i64/f64 直接
        // 被驱动拒绝。两阶段：
        // ① 列类型真推断（本批）：`<col> OP $N` 的 col 查 entity_graph 实体
        //   列类型 → PG OID；查到即申报该类型。
        // ② 启发兜底（BATCH-111）：对端是字符串字面量 → TEXT。
        // ③ 都不命中 → INT8 缺省（引擎主键恒 Int64，点查/范围主路径恰好正确）。
        let n = count_placeholders(&stmt.sql);
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut types = vec![PgType::INT8; n];
        if let Some(skeleton) = stmt.ast_skeleton.as_ref() {
            fill_param_types_from_ast(&mut types, skeleton, Some(&self.db));
        }
        Ok(types)
    }

    fn get_result_schema(
        &self,
        stmt: &Self::Statement,
        _column_format: Option<&Format>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(stmt.fields.as_ref().clone())
    }
}

pub(crate) struct PksExtendedQueryHandler {
    pub(crate) ctx: Arc<PksSessionContext>,
    pub(crate) db: Arc<PksDb>,
    /// G-17 v2：连接级路由器（事务命令执行体 + DML 事务注入源）
    pub(crate) router: Arc<PksSqlRouter>,
    pub(crate) max_rows: usize,
    /// plan64 切片1：COPY IN 会话槽（与 simple handler / CopyHandler 共用）
    pub(crate) copy_slot: Arc<CopySlot>,
    /// BATCH-133：连接级认证身份（do_query 在外层注入 scope）
    pub(crate) identity: Arc<std::sync::Mutex<Option<Principal>>>,
}

#[async_trait]
impl ExtendedQueryHandler for PksExtendedQueryHandler {
    type Statement = PksPrepared;
    type QueryParser = PksQueryParser;

    fn query_parser(&self) -> Arc<Self::QueryParser> {
        Arc::new(PksQueryParser {
            ctx: Arc::clone(&self.ctx),
            db: Arc::clone(&self.db),
        })
    }

    async fn do_query<C>(
        &self,
        client: &mut C,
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
        // BATCH-133：在已认证 Principal 的 scope 内执行（多用户）。
        let principal = self
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        pks_auth::principal_context::scope_with_auth(
            principal,
            None,
            self.do_query_inner(client, portal, _max_rows),
        )
        .await
    }
}

impl PksExtendedQueryHandler {
    /// BATCH-133：原 do_query 体（由 trait do_query 在身份 scope 内调用）。
    async fn do_query_inner<C>(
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
        // plan64 切片1：COPY 网关（扩展协议同口径；COPY 无 $N 参数形态，
        // 必须在 v7 参数化分支之前拦截）。
        if let Some(resp) = try_copy_gateway(
            &self.ctx,
            &self.db,
            &self.router,
            &portal.statement.statement.sql,
            &self.copy_slot,
        )
        .await
        {
            return resp;
        }
        // v7 参数化路径（wire_compare 2026-10-08）：有 Bind 参数且骨架 AST
        // 在位 → 克隆骨架回填参数（Expr::Placeholder → Expr::Value），回填后
        // AST 直送 router.route(stmt)——Parse 阶段一次解析、N 次 Bind 复用，
        // 换参数零重解析，且无文本注入面（回填是类型化 AST 操作）。
        // 兜底：骨架缺失（多语句/方言解析失败）或回填失败 → v1 文本代入路径。
        let binary = matches!(
            portal.parameter_format,
            pgwire::api::portal::Format::UnifiedBinary
        );
        // BATCH-111：Bind 的**结果**格式（客户端要求 DataRow 用什么编码）。
        // tokio-postgres/libpq 默认请求二进制——此前一律文本，驱动按大端
        // 二进制解析文本字节必失败（真实驱动 e2e 抓出）。
        let result_binary = matches!(
            portal.result_column_format,
            pgwire::api::portal::Format::UnifiedBinary
        );
        let result_fmt = if result_binary {
            pgwire::api::results::FieldFormat::Binary
        } else {
            pgwire::api::results::FieldFormat::Text
        };
        if !portal.parameters.is_empty()
            && let Some(skeleton) = portal.statement.statement.ast_skeleton.as_ref()
        {
            let params = crate::handlers::skeleton::decode_bind_params(
                &portal.parameters,
                binary,
            );
            let mut stmt = (**skeleton).clone();
            match crate::handlers::skeleton::substitute_placeholders_ast(&mut stmt, &params) {
                Ok(()) => {
                    let sql = portal.statement.statement.sql.clone();
                    return crate::handlers::run_filled_ast(
                        &self.ctx,
                        &self.db,
                        &self.router,
                        &sql,
                        stmt,
                        self.max_rows,
                        result_fmt,
                    )
                    .await
                    .map(|mut rs| rs.pop().expect("run_filled_ast 必返回单响应"));
                }
                Err(e) => {
                    return Err(user_error(SQLSTATE_INTERNAL, format!("parameter bind failed: {e}")));
                }
            }
        }
        // v1 兜底路径：无参数（SQL 无 $N）或骨架缺失——文本原样执行。
        // 有参数但骨架缺失时保留文本代入（旧行为的兼容面）。
        let sql = if portal.parameters.is_empty() {
            portal.statement.statement.sql.clone()
        } else {
            substitute_placeholders(
                &portal.statement.statement.sql,
                &portal.parameters,
                binary,
            )
        };
        route_and_execute_fmt(&self.ctx, &self.db, &self.router, &sql, self.max_rows, result_fmt)
            .await
            .map(|mut rs| rs.pop().expect("route_and_execute 必返回单响应"))
    }
}

/// 回填后 AST 的执行入口（v7，自由函数——do_query 的 trait impl 外）：
/// Query/DML/DDL 分类与 route_and_execute 相同，但 stmt 已就位——router/
/// catalog 网关直接吃 AST，不再 parse。
/// `result_fmt`（BATCH-111）：Bind 请求的 DataRow 编码格式（客户端默认
/// 二进制）——传给 SELECT 出口，RowDescription 与字节流保持一致。
pub(crate) async fn run_filled_ast(
    ctx: &Arc<PksSessionContext>,
    db: &Arc<PksDb>,
    router: &Arc<PksSqlRouter>,
    sql: &str,
    stmt: sqlparser::ast::Statement,
    max_rows: usize,
    result_fmt: pgwire::api::results::FieldFormat,
) -> PgWireResult<Vec<Response>> {
    // 目录/会话命令在 Parse 阶段已放行——骨架 None，不会进这里；
    // 防御性保留网关优先（语义与 route_and_execute 一致）。
    if let Some(resp) =
        super::handlers_impl::try_catalog_gateway(ctx, db, router, sql, max_rows).await
    {
        return resp;
    }
    // 分类用回填后的 AST（$N 已消解，classify 行为与原 SQL 一致）
    use sqlparser::ast::Statement as S;
    let category = match &stmt {
        S::Query(_) => super::SqlCategory::Query,
        S::Insert(_) | S::Update(_) | S::Delete(_) | S::Merge(_) => super::SqlCategory::Dml,
        S::CreateTable(_) | S::Drop { .. } | S::CreateIndex(_) | S::AlterTable(_) => super::SqlCategory::Ddl,
        S::Explain { .. } => super::SqlCategory::Explain,
        _ => super::SqlCategory::Unsupported,
    };
    match category {
        super::SqlCategory::Query => {
            let resp = router
                .execute_stmt(&stmt)
                .await
                .map_err(|e| super::user_error(super::SQLSTATE_INTERNAL, format!("{e}")))?;
            use pks_datafusion::RouteResult;
            match resp {
                RouteResult::Dsqp(r) => {
                    // DSQP 结果是 HashMap + 文本渲染，**没有类型 schema**——
                    // 客户端请求二进制时无法就地转码（JSON→typed binary 无类型
                    // 可依）。BATCH-111：bin 请求回落 DataFusion 重执行（filled
                    // AST 已消解占位符，DF 有真 schema），文本请求保持原快路径。
                    if result_fmt == pgwire::api::results::FieldFormat::Binary {
                        let filled_sql = stmt.to_string();
                        let (fields, rows) =
                            super::plan_and_execute_fmt(ctx, &filled_sql, max_rows, result_fmt)
                                .await?;
                        return Ok(vec![super::query_response(fields, rows)]);
                    }
                    // 文本：FieldInfo 恒 Text（portal_dsqp_columns）——与字节一致。
                    let columns = portal_dsqp_columns(&r);
                    let rows = portal_dsqp_rows(&r);
                    Ok(vec![super::query_response(columns, rows)])
                }
                RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
                    // 参数化查询回落 DF：走 plan_and_execute（skeleton SQL 的
                    // 参数已被回填消解，用文本 SQL 重 plan——与 v1 同语义）
                    let (fields, rows) =
                        super::plan_and_execute_fmt(ctx, sql, max_rows, result_fmt).await?;
                    Ok(vec![super::query_response(fields, rows)])
                }
                RouteResult::Multi(_) => super::plan_and_execute_fmt(ctx, sql, max_rows, result_fmt)
                    .await
                    .map(|(f, r)| vec![super::query_response(f, r)]),
            }
        }
        super::SqlCategory::Dml | super::SqlCategory::Ddl => {
            let tag = super::execute_write_with_stmt(db, Some(router), sql, Some(stmt)).await?;
            Ok(vec![Response::Execution(tag)])
        }
        // plan62 F-03③：EXPLAIN 放行（MVP 只放自动提交，事务内拒绝——
        // 与 simple 路径 route_and_execute 的 Explain 臂同语义）。
        super::SqlCategory::Explain => {
            if router.active_txn().is_some() {
                return Err(super::user_error(
                    super::SQLSTATE_NOT_SUPPORTED,
                    "EXPLAIN inside a transaction block is not supported yet",
                ));
            }
            let (fields, rows) =
                super::plan_and_execute_fmt(ctx, sql, max_rows, result_fmt).await?;
            Ok(vec![super::query_response(fields, rows)])
        }
        super::SqlCategory::Unsupported => Err(super::user_error(
            super::SQLSTATE_NOT_SUPPORTED,
            "unsupported statement: v1.3 allows Query/DML/DDL/EXPLAIN/txn-commands",
        )),
        // plan64 切片1：COPY 正常由 do_query 前置网关接管，本路径（v7 参数化
        // 回填）不会出现 COPY；防御性诚实拒绝。
        super::SqlCategory::Copy => Err(super::user_error(
            super::SQLSTATE_NOT_SUPPORTED,
            "COPY is handled by the COPY subprotocol gateway before routing",
        )),
    }
}

/// DSQP 响应 → wire 行（v7 参数化 Query 出口）。
///
/// 列名来自 DsqpResponse.data 行的 key（DSQP 行是全列 HashMap）——与
/// `try_router_fast_path` 的 DSQP 分支同口径（快路径只 CAST TEXT 是因为
/// F8 快路径只放裸列投影；这里走 DSQP 真路径，列序有 schema 保障）。
/// 空结果集时列定义只能无——由 router 侧 Multi/DF 回落路径给列（见
/// run_filled_ast 的空集回落）。
pub(crate) fn portal_dsqp_columns(resp: &pks_datafusion::protocol::DsqpResponse) -> Arc<Vec<FieldInfo>> {
    let mut names: Vec<String> = Vec::new();
    for row in &resp.data {
        for k in row.keys() {
            if !names.iter().any(|n| n == k) {
                names.push(k.clone());
            }
        }
        if !names.is_empty() {
            break; // 首行 key 集即列定义
        }
    }
    Arc::new(
        names
            .iter()
            .map(|n| FieldInfo::new(n.clone(), None, None, PgType::TEXT, FieldFormat::Text))
            .collect(),
    )
}

pub(crate) fn portal_dsqp_rows(
    resp: &pks_datafusion::protocol::DsqpResponse,
) -> Vec<pgwire::messages::data::DataRow> {
    let fields = portal_dsqp_columns(resp);
    let mut rows = Vec::with_capacity(resp.data.len());
    for row_map in &resp.data {
        let mut encoder = DataRowEncoder::new(Arc::clone(&fields));
        for f in fields.iter() {
            let cell = row_map.get(f.name()).and_then(super::json_to_text);
            // TEXT 编码无失败面
            let _ = encoder.encode_field(&cell);
        }
        rows.push(encoder.take_row());
    }
    rows
}

// ===== BATCH-111 参数类型启发 / BATCH-113 列类型真推断 =====
use pks_datafusion::entity::FieldType;


/// 从骨架 AST 推断每个 `$N` 的 PG 类型（比较语境：`<col> OP $N`）。
///
/// 推断优先级（BATCH-113）：
/// 1. **列类型真推断**：`<col> OP $N` 的 col 是裸标识符 → 从 FROM 表
///    （entity_graph）查列类型 → PG OID。
/// 2. **字面量启发**（BATCH-111）：对端是字符串字面量 → TEXT。
/// 3. **INT8 缺省**：PK 恒 Int64（引擎 DDL 类型提升），点查/范围主路径
///    恰好正确。
///
/// 诚实边界：只解析裸列名（限定名/表达式对端不查表）；FROM 解析不到
/// 表名或表不在 entity_graph（如 CTE/子查询产物）时落到启发/缺省。
fn fill_param_types_from_ast(
    types: &mut [PgType],
    stmt: &sqlparser::ast::Statement,
    db: Option<&Arc<PksDb>>,
) {
    use sqlparser::ast::Statement as S;
    // 遍历收集 (placeholder_index, 对端表达式) 的比较对 + FROM 表名
    let mut pairs: Vec<(usize, sqlparser::ast::Expr)> = Vec::new();
    let mut tables: Vec<String> = Vec::new();
    match stmt {
        S::Query(q) => {
            if let sqlparser::ast::SetExpr::Select(sel) = &*q.body {
                for twj in &sel.from {
                    if let sqlparser::ast::TableFactor::Table { name, .. } = &twj.relation {
                        tables.push(leaf_table_name(name));
                    }
                    for j in &twj.joins {
                        if let sqlparser::ast::TableFactor::Table { name, .. } = &j.relation {
                            tables.push(leaf_table_name(name));
                        }
                    }
                }
                if let Some(w) = sel.selection.as_ref() {
                    collect_placeholder_comparisons(w, &mut pairs);
                }
                if let Some(h) = sel.having.as_ref() {
                    collect_placeholder_comparisons(h, &mut pairs);
                }
            }
        }
        S::Update(upd) => {
            if let sqlparser::ast::TableFactor::Table { name, .. } = &upd.table.relation {
                tables.push(leaf_table_name(name));
            }
            if let Some(w) = upd.selection.as_ref() {
                collect_placeholder_comparisons(w, &mut pairs);
            }
        }
        S::Delete(del) => {
            use sqlparser::ast::FromTable;
            let twjs = match &del.from {
                FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
            };
            for twj in twjs {
                if let sqlparser::ast::TableFactor::Table { name, .. } = &twj.relation {
                    tables.push(leaf_table_name(name));
                }
            }
            if let Some(w) = del.selection.as_ref() {
                collect_placeholder_comparisons(w, &mut pairs);
            }
        }
        _ => {}
    }
    for (idx, other) in pairs {
        if let Some(slot) = types.get_mut(idx) {
            if let Some(db) = db {
                // ① 列类型真推断：对端是裸标识符 → 查表列类型
                if let sqlparser::ast::Expr::Identifier(id) = &other {
                    if let Some(t) = column_pg_type(db, &tables, &id.value) {
                        *slot = t;
                        continue;
                    }
                }
            }
            // ② 字面量启发：对端是字符串字面量 → TEXT
            if matches!(
                other,
                sqlparser::ast::Expr::Value(v) if matches!(v.value, sqlparser::ast::Value::SingleQuotedString(_))
            ) {
                *slot = PgType::TEXT;
            }
            // ③ 否则维持 INT8 缺省
        }
    }
}

/// ObjectName → 叶表名（去 schema 前缀，小写归一）。
fn leaf_table_name(name: &sqlparser::ast::ObjectName) -> String {
    name.0
        .last()
        .map(|p| match p {
            sqlparser::ast::ObjectNamePart::Identifier(i) => i.value.to_ascii_lowercase(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// 在候选表里查列 → PG 类型（首个命中表优先）。
fn column_pg_type(db: &PksDb, tables: &[String], col: &str) -> Option<PgType> {
    let graph = db.entity_graph_handle();
    let col_lower = col.to_ascii_lowercase();
    for t in tables {
        let Some(entity) = graph.get(t.as_str()) else { continue };
        let f = entity
            .fields
            .iter()
            .find(|f| f.name.to_ascii_lowercase() == col_lower)?;
        return Some(match f.field_type {
            FieldType::I64 => PgType::INT8,
            FieldType::F64 => PgType::FLOAT8,
            FieldType::Bool => PgType::BOOL,
            FieldType::Bytes => PgType::BYTEA,
            FieldType::Date => PgType::DATE,
            FieldType::Time => PgType::TIME,
            FieldType::Timestamp => PgType::TIMESTAMP,
            // String/Json/Decimal/其余 → text（与 pg_catalog field_type_oid 同口径）
            _ => PgType::TEXT,
        });
    }
    None
}

/// 递归收集 `<col> OP $N` / `$N OP <col>` 比较对（OP ∈ =,!=,<,<=,>,>=）。
fn collect_placeholder_comparisons(
    expr: &sqlparser::ast::Expr,
    out: &mut Vec<(usize, sqlparser::ast::Expr)>,
) {
    use sqlparser::ast::{BinaryOperator, Expr};
    if let Expr::BinaryOp {
        left,
        op,
        right,
    } = expr
        && matches!(
            op,
            BinaryOperator::Eq
                | BinaryOperator::NotEq
                | BinaryOperator::Lt
                | BinaryOperator::LtEq
                | BinaryOperator::Gt
                | BinaryOperator::GtEq
        )
    {
        if let Some(idx) = placeholder_index(left) {
            out.push((idx, (**right).clone()));
        }
        if let Some(idx) = placeholder_index(right) {
            out.push((idx, (**left).clone()));
        }
    }
    // 递归子表达式（AND/OR 链、嵌套谓词）
    match expr {
        Expr::BinaryOp { left, right, .. } => {
            collect_placeholder_comparisons(left, out);
            collect_placeholder_comparisons(right, out);
        }
        Expr::Nested(e) => collect_placeholder_comparisons(e, out),
        Expr::IsFalse(e) | Expr::IsTrue(e) | Expr::IsNull(e) | Expr::IsNotNull(e) => {
            collect_placeholder_comparisons(e, out);
        }
        _ => {}
    }
}

/// 表达式是 `$N` 占位符 → 返回 N-1 下标。
fn placeholder_index(expr: &sqlparser::ast::Expr) -> Option<usize> {
    if let sqlparser::ast::Expr::Value(v) = expr
        && let sqlparser::ast::Value::Placeholder(p) = &v.value
    {
        p.trim_start_matches('$').parse::<usize>().ok().map(|n| n.saturating_sub(1))
    } else {
        None
    }
}
