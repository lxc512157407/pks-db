use super::*;
/// Parse 阶段产物：原文 + plan 得到的结果 schema（Describe 直接回它，不重复 plan）。
#[derive(Clone)]
pub(crate) struct PksPrepared {
    sql: String,
    fields: Arc<Vec<FieldInfo>>,
}

pub(crate) struct PksQueryParser {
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

pub(crate) struct PksExtendedQueryHandler {
    pub(crate) ctx: Arc<PksSessionContext>,
    pub(crate) db: Arc<PksDb>,
    /// G-17 v2：连接级路由器（事务命令执行体 + DML 事务注入源）
    pub(crate) router: Arc<PksSqlRouter>,
    pub(crate) max_rows: usize,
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
        route_and_execute(&self.ctx, &self.db, &self.router, &sql, self.max_rows)
            .await
            .map(|mut rs| rs.pop().expect("route_and_execute 必返回单响应"))
    }
}

