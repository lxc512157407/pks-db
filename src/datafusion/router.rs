//! `PksSqlRouter` — DSQP / DataFusion 双路由（核心设计）+ 执行缓存。
//!
//! 路由规则（docs/plan-datafusion-integration.md §2.3）：
//! 0. **执行缓存命中**（复杂查询重复执行）→ 直接返回缓存结果，跳过 DataFusion。
//! 1. 尝试转译为 DSQP；**成功**（简单 CRUD）→ [`PksDb::execute_async`] DSQP 直译路径。
//! 2. **转译失败**（JOIN/子查询/聚合等）→ DataFusion 执行，**结果写入执行缓存**。
//!
//! 存储与查询解耦：DSQP 与 DataFusion 都只通过 `PksDb` 公开访问器读写，互不侵入。
//! 执行缓存仅作用于复杂（DataFusion）路径；简单查询由引擎自身 `CacheManager` 负责。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
use thiserror::Error;

// 重新导出辅助函数（来自兄弟模块 router_utils）
pub use super::router_utils::{
    InvalidationScope, collect_table, expr_has_function, expr_has_subquery, extract_pitr_version,
    extract_where_clause, is_complex_statement, leaf_name, proj_has_function,
    statement_table_names, write_invalidation_for_stmt,
};

/// 工作项1：成本感知路由的大表阈值。
///
/// 当查询**未命中 PK/indexed 等值**且表行数 ≥ 此值时，走 DataFusion（避免大表
/// 无索引全扫的潜在负优化）。命中 PK/indexed 或小表则走 DSQP。
///
/// 取值：保守的工程经验值。同后端下 DSQP 直调 `storage.scan` 通常 ≤ DataFusion
/// （少了逻辑/物理计划优化开销），故阈值取偏大的保守值，让绝大多数查询仍走 DSQP。
/// datafusion 47+arrow 55 的 release 编译在本机过重，未能用 criterion 实测精确
/// 交叉点；生产环境应根据真实查询延迟观测后调整（后续可经 config 暴露）。
const ROW_THRESHOLD: u64 = 100_000;

/// 路由执行结果：标记走了哪条路径，便于上层处理与观测。
#[derive(Debug)]
pub enum RouteResult {
    /// 走了 DSQP 直译路径（简单查询）。
    Dsqp(DsqpResponse),
    /// 走了 DataFusion 路径（复杂查询：JOIN/子查询/聚合等）。
    DataFusion(Vec<RecordBatch>),
    /// 命中执行缓存（复杂查询重复执行，跳过 DataFusion）。
    DataFusionCacheHit(Vec<RecordBatch>),
}

/// 路由执行错误。
#[derive(Debug, Error)]
pub enum RouterError {
    #[error("DSQP 执行失败: {0}")]
    Dsqp(#[from] crate::error::PksError),
    #[error("DataFusion 执行失败: {0}")]
    DataFusion(#[from] datafusion::common::DataFusionError),
}

/// 外部表本地化进度信息（供 Dashboard API 序列化）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ForeignLocalizationInfo {
    pub name: String,
    pub source: String,
    pub localized: bool,
    pub rows_copied: i64,
    pub row_count: i64,
    pub last_query_at: Option<String>,
    pub last_copy_at: Option<String>,
    /// 外部源完整 JSON（供编辑预填）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind_json: Option<String>,
    /// 脱敏连接串（密码替换为 `***`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub masked_conn_str: Option<String>,
}

/// DSQP / DataFusion 双路由器。
pub struct PksSqlRouter {
    db: Arc<PksDb>,
    ctx: Arc<PksSessionContext>,
    cache: DataFusionCache,
}

/// 将连接串中的密码替换为 `***`，用于列表展示。
///
/// 输入格式：`postgres://user:password@host:port/db`
/// 输出格式：`postgres://user:***@host:port/db`
///
/// 文件路径（无 `://`）原样返回。
pub(crate) fn mask_conn_str(conn_str: &str) -> String {
    // 非 URL 格式（如 SQLite 路径）直接返回
    if !conn_str.contains("://") {
        return conn_str.to_string();
    }
    let scheme_end = conn_str.find("://").unwrap();
    let scheme = &conn_str[..scheme_end + 3];
    let rest = &conn_str[scheme_end + 3..];

    // 查找 @ 分隔符（userinfo 和 host 之间）
    if let Some(at_pos) = rest.rfind('@') {
        let userinfo = &rest[..at_pos];
        let host_part = &rest[at_pos..];

        // 在 userinfo 中找密码分隔符
        if let Some(colon_pos) = userinfo.find(':') {
            let user = &userinfo[..colon_pos];
            return format!("{}{}:***{}", scheme, user, host_part);
        } else {
            // 无密码（只有 user）
            return format!("{}{}{}", scheme, userinfo, host_part);
        }
    }
    // 无 @（异常格式），原样返回
    conn_str.to_string()
}

impl PksSqlRouter {
    pub fn new(db: Arc<PksDb>) -> Self {
        let ctx = Arc::new(PksSessionContext::new(&db));
        Self {
            db,
            ctx,
            cache: DataFusionCache::new(),
        }
    }

    /// 跨请求 SQL 事务路径：复用已存在的 `PksSessionContext`（来自 `TxnSessionRegistry`）。
    ///
    /// 与 `new()` 的区别：`new()` 每次构建全新 context（自动提交模式，请求结束即弃）；
    /// 本方法复用注册表里的 context，使 BEGIN/COMMIT/ROLLBACK 跨请求生效。
    /// `db` 仍传入以便路由判断（DSQP 直译路径需要）。
    pub fn with_context(db: Arc<PksDb>, ctx: Arc<PksSessionContext>) -> Self {
        Self {
            db,
            ctx,
            cache: DataFusionCache::new(),
        }
    }

    /// 自定义执行缓存参数（TTL 秒 / 最大条目数）。
    pub fn with_cache_config(mut self, ttl_secs: u64, max_entries: u64) -> Self {
        self.cache = DataFusionCache::with_config(ttl_secs, max_entries);
        self
    }

    /// 访问执行缓存（用于失效/观测，如 Phase 3 的 DELETE 事件失效）。
    pub fn cache(&self) -> &DataFusionCache {
        &self.cache
    }

    /// 执行 SQL 并返回 JSON 行（统一 DSQP 与 DataFusion 两种结果，供 HTTP/外部消费）。
    ///
    /// - DSQP 结果：`DsqpResponse.data`（已是 `HashMap`）→ JSON 对象。
    /// - DataFusion 结果：`RecordBatch` → JSON 行（`record_batches_to_rows`）。
    pub async fn execute_rows(&self, sql: &str) -> Result<Vec<serde_json::Value>, RouterError> {
        match self.execute(sql).await? {
            RouteResult::Dsqp(resp) => Ok(resp
                .data
                .into_iter()
                .map(|m| serde_json::Value::Object(m.into_iter().collect()))
                .collect()),
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => Ok(
                crate::datafusion::arrow_conv::record_batches_to_rows(&batches),
            ),
        }
    }

    /// 本地化外部表（路径B / 路径A 的同一入口）。
    ///
    /// 把外部表数据按 `condition` 复制到 PKS 本地表。完成后：
    /// - 目标表的 `ForeignTableMeta.localized` 置为 `true`（condition = "1=1" 时）
    /// - 后续查询自动走 DSQP 快路径（已本地化的 provider swap 为 PksTableProvider）
    ///
    /// # 参数
    /// - `external_table`: 已注册的外部表名
    /// - `pks_table`: 目标 PKS 表名
    /// - `condition`: WHERE 条件（`"1=1"` = 全量复制）
    pub async fn localize_external_table(
        &self,
        external_table: &str,
        pks_table: &str,
        condition: &str,
    ) -> Result<crate::datafusion::CopyStats, crate::error::PksError> {
        let engine = crate::datafusion::CopyEngine::new(&self.db, &self.ctx);
        engine
            .copy_where(external_table, pks_table, condition)
            .await
    }

    /// 透明查询外部表（路径B：联邦查询 + 自动按需复制）。
    ///
    /// 用户可通过 `/api/foreign/query` 端点调用此方法，
    /// 先返回联邦查询结果，再异步本地化命中的数据。
    ///
    /// 实现说明：
    /// - 联邦查询：委托给 DataFusion（route() 已实现）
    /// - 自动按需复制：`route()` 内部已对单表 SELECT 自动触发后台复制（P2）
    /// - 手动触发：仍可通过 `/api/foreign/localize` 手动指定 condition
    pub async fn query_foreign(&self, sql: &str) -> Result<Vec<serde_json::Value>, RouterError> {
        self.execute_rows(sql).await
    }

    /// 🎯 P2：后台自动按需本地化。
    ///
    /// 当 `route()` 检测到查询涉及未本地化外部表时调用。
    /// 从 SQL 中提取 WHERE 条件（仅单表 SELECT），在后台 spawn 一个 tokio 任务
    /// 调用 `CopyEngine::copy_where()` 按条件复制数据到 PKS。
    ///
    /// 不阻塞当前查询响应；复制结果（成功/失败）通过日志观测。
    ///
    /// 实现说明：后台任务构建**独立的** `PksSessionContext`（`PksSessionContext` 不可
    /// Clone，但 `new()` 会从 `__foreign_tables` 系统表恢复外部表元数据，故新 ctx
    /// 能看到已注册的外部表 DataFusion catalog）。
    fn spawn_background_localization(&self, tables: &[String], sql: &str) {
        // 仅处理单表查询（多表 JOIN 无法简单映射 condition）
        if tables.len() != 1 {
            return;
        }
        let table = tables[0].clone();
        // 提取 WHERE 条件（简单 SELECT 才有）
        let condition = extract_where_clause(sql).unwrap_or_else(|| "1=1".to_string());
        // 条件为空或全表扫描 → 降级为手动触发，不自动全量复制
        let is_full_scan = condition.eq_ignore_ascii_case("1=1")
            || condition.is_empty()
            || condition.eq_ignore_ascii_case("true");
        if is_full_scan {
            tracing::debug!(
                table = %table,
                "检测到全表扫描条件，跳过自动本地化（用户可手动触发 /api/foreign/localize）"
            );
            return;
        }

        // B2 去重：同一外部表的并发查询只触发一次后台复制。
        // 标记存 PksDb（长驻），router 每请求新建故不能存自身。
        if !self.db.try_start_localizing(&table) {
            tracing::debug!(
                table = %table,
                "已有后台本地化任务在进行，跳过重复 spawn"
            );
            return;
        }

        let db = Arc::clone(&self.db);
        let table_name = table.clone();
        let cond = condition.clone();

        tracing::info!(
            table = %table,
            condition = %condition,
            "触发后台自动按需本地化"
        );

        // detach 到后台，不阻塞当前查询
        tokio::spawn(async move {
            // 构建独立 ctx（会从 __foreign_tables 恢复外部表元数据；catalog 注册
            // 由 CopyEngine.copy_where 内部按需重建）。
            let ctx = PksSessionContext::new(&db);
            let engine = crate::datafusion::CopyEngine::new(&db, &ctx);
            let result = engine.copy_where(&table_name, &table_name, &cond).await;

            // 无论成功失败都释放去重标记，让后续查询可重试
            db.finish_localizing(&table_name);

            match result {
                Ok(stats) => {
                    tracing::info!(
                        table = %table_name,
                        rows_copied = stats.rows_copied,
                        "后台自动按需本地化完成"
                    );
                    // B2 核心修复：本地化完成后必须【落盘】localized=true。
                    // 此前只改了本 spawn 内局部 ctx 的内存 meta，进程重启/新请求的
                    // router 根本看不到 → localized 永远 false → 永远走联邦查询路径。
                    //
                    // 同步更新本 ctx 的 provider 包装器（swap_to_local），使本 ctx 后续
                    // 查询立即切到 PKS 本地表 provider（DSQP 快路径）。
                    if let Some(handle) = ctx.get_foreign_table_meta(&table_name) {
                        if let Ok(mut meta) = handle.write() {
                            meta.localized = true;
                            meta.last_copy_at = Some(chrono::Utc::now().to_rfc3339());
                            // 落盘（localized=true 持久化到 __foreign_tables）
                            if let Err(e) =
                                crate::datafusion::persist_foreign_table_meta(&db, &meta)
                            {
                                tracing::warn!(
                                    table = %table_name,
                                    error = %e,
                                    "落盘 localized=true 失败（本 ctx 已切，但新请求看不到）"
                                );
                            }
                        }
                    }
                    // provider 切换：把 ForeignTableProvider 的内部 provider 换成 PKS 本地表
                    if let Some(ftp) = ctx.get_foreign_provider(&table_name) {
                        // 取本地 PKS 表的 entity（已由 copy_where 建表写入 entity_graph）
                        if let Some(entity) = db
                            .entity_graph()
                            .get(&table_name)
                            .map(|e| Arc::new(e.clone()))
                        {
                            let pks_provider = crate::datafusion::PksTableProvider::new(
                                db.storage(),
                                table_name.clone(),
                                entity,
                            );
                            if let Err(e) = ftp.swap_to_local(Arc::new(pks_provider)) {
                                tracing::warn!(
                                    table = %table_name,
                                    error = %e,
                                    "swap_to_local 失败（本 ctx 查询仍走外部源）"
                                );
                            }
                        } else {
                            tracing::warn!(
                                table = %table_name,
                                "swap_to_local 跳过：entity_graph 中无本地表定义（copy_where 未建表？）"
                            );
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        table = %table_name,
                        error = %e,
                        "后台自动本地化失败"
                    );
                }
            }
        });
    }

    /// 返回所有外部表的本地化统计信息。
    ///
    /// 供 Dashboard 的"本地化进度"面板使用。
    pub fn localization_stats(&self) -> Vec<ForeignLocalizationInfo> {
        self.ctx
            .list_foreign_tables()
            .into_iter()
            .map(|(name, _)| {
                if let Some(handle) = self.ctx.get_foreign_table_meta(&name) {
                    if let Ok(meta) = handle.read() {
                        let kind_json = meta
                            .kind
                            .as_ref()
                            .map(|k| serde_json::to_string(k).ok())
                            .unwrap_or_default();
                        let masked_conn_str = meta
                            .kind
                            .as_ref()
                            .and_then(ExternalSourceKind::db_conn_str)
                            .map(mask_conn_str);
                        return ForeignLocalizationInfo {
                            name: name.clone(),
                            source: meta.source_table.clone(),
                            localized: meta.localized,
                            rows_copied: meta.rows_copied,
                            row_count: meta.row_count,
                            last_query_at: meta.last_query_at.clone(),
                            last_copy_at: meta.last_copy_at.clone(),
                            kind_json,
                            masked_conn_str,
                        };
                    }
                }
                ForeignLocalizationInfo {
                    name,
                    source: String::new(),
                    localized: false,
                    rows_copied: 0,
                    row_count: 0,
                    last_query_at: None,
                    last_copy_at: None,
                    kind_json: None,
                    masked_conn_str: None,
                }
            })
            .collect()
    }

    /// 路由执行一条 SQL。
    ///
    /// - 简单 SQL（可转译 DSQP，含 UPDATE）→ [`RouteResult::Dsqp`]
    /// - 复杂 SQL（无法转译）→ [`RouteResult::DataFusion`]（首次）/ [`RouteResult::DataFusionCacheHit`]（命中）
    /// - 写/DDL 成功后自动失效相关表缓存
    ///
    /// **#3 优化**：SQL 只解析一次，AST 复用于复杂度判定 / 表名提取 / 写失效 / 转译
    /// **模式缓存**：新增SQL模式缓存，相同结构不同参数的查询复用解析结果
    /// （原先最多解析 4 次：转译 + 表名 + 失效 + DataFusion 内部）。
    pub async fn execute(&self, sql: &str) -> Result<RouteResult, RouterError> {
        use super::router_utils::InvalidationScope;

        // 0. 执行缓存命中（复杂查询重复）→ 直接返回，不解析
        if let Some(cached) = self.cache.get_execution(sql) {
            return Ok(RouteResult::DataFusionCacheHit((*cached).clone()));
        }

        // 🎯 新增：模式缓存检查（避免重复解析相同结构）
        let sql_pattern = self.extract_sql_pattern(sql);
        if let Some(cached_ast) = self.cache.get_ast_pattern(&sql_pattern) {
            tracing::debug!(sql_pattern = %sql_pattern, "SQL模式缓存命中，复用解析结果");
            // 使用缓存的AST，跳过解析步骤
            let stmt = Some(&*cached_ast); // Arc<Statement> -> &Statement
            // 继续原有流程
            let write_scope = stmt.and_then(write_invalidation_for_stmt);
            let result = self.route(sql, stmt).await?;
            self.apply_invalidation(write_scope);
            return Ok(result);
        }

        // 1. 解析一次
        let parsed = crate::sql_compat::parser::parse_sql(sql).ok();
        let stmt = parsed
            .as_ref()
            .and_then(|s| if s.len() == 1 { Some(&s[0]) } else { None });

        // 🎯 缓存解析结果（模式层）
        if let Some(stmt) = stmt {
            self.cache
                .put_ast_pattern(sql_pattern.clone(), Arc::new(stmt.clone()));
        }

        // 2. 从同一 AST 预计算写/DDL 失效范围
        let write_scope = stmt.and_then(write_invalidation_for_stmt);

        // 3. 路由执行（简单→DSQP，复杂/失败→DataFusion）
        let result = self.route(sql, stmt).await?;

        // 4. 写/DDL 成功 → 失效（无重复解析）
        self.apply_invalidation(write_scope);
        Ok(result)
    }

    /// 提取SQL模式（用于模式缓存）
    /// 将具体值替换为占位符，相同结构的SQL生成相同的模式指纹
    fn extract_sql_pattern(&self, sql: &str) -> String {
        // SQL模式提取：将数字和字符串字面量替换为占位符 '?'
        // 使用简单的状态机，避免regex依赖
        let mut chars = sql.chars().peekable();
        let mut result = String::with_capacity(sql.len());
        let mut in_string = false;
        let mut string_char = ' ';

        while let Some(c) = chars.next() {
            if in_string {
                if c == string_char {
                    // 结束字符串字面量（闭合引号保留，内容已折叠为单个 '?'）
                    in_string = false;
                    result.push(c);
                }
                // 字符串内的字符一律丢弃（已被开头的 '?' 折叠）
                // 注意：转义引号（''）在 SQL 中表示字面量内的一个引号，这里简化处理
                continue;
            }
            match c {
                '\'' | '"' => {
                    // 开始字符串字面量：用单个 '?' 替代整个内容
                    in_string = true;
                    string_char = c;
                    result.push('?');
                    result.push(c);
                }
                '0'..='9' => {
                    // 替换连续数字为单个 '?'
                    result.push('?');
                    while chars.peek().map(|&ch| ch.is_ascii_digit()).unwrap_or(false) {
                        chars.next();
                    }
                }
                _ => {
                    result.push(c);
                }
            }
        }
        result
    }

    /// 路由内核：简单查询（含 UPDATE 等可转译写）→ DSQP 转译执行；否则 DataFusion 兜底 + 写缓存。
    ///
    /// **外部表路由**（plans/2.dashboard数据导入导出.md Phase 1-3）：
    /// - 查询涉及**未本地化**外部表 → 走 DataFusion 联邦查询路径（委托外部 provider）；
    ///   后续异步触发 CopyEngine 按需复制命中的数据（路径B）。
    /// - 查询涉及**已本地化**外部表 或 纯本地表 → 尝试 DSQP 转译；失败则 DataFusion。
    async fn route(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::Statement;

        // 🎯 DDL 语句处理
        if let Some(stmt) = stmt {
            // DROP TABLE → 接通内核 PksDb::drop_table（#16 修复）。内核 drop_table 完整实现：
            // schema_lock + 不可变表保护 + 存储删除 + entity/relation 清理 + 缓存失效 + 持久化。
            // 不走 DataFusion：PksTableProvider 无 drop 钩子，且 register_all 每次从
            // entity_graph 重注册，DataFusion DROP 连会话内"消失"都维持不住，更不删存储数据。
            if let Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Table,
                names,
                if_exists,
                ..
            } = stmt
            {
                for name in names {
                    let table = leaf_name(&name);
                    match self.db.drop_table(&table) {
                        Ok(()) => {}
                        // IF EXISTS：表不存在时静默跳过（SQL 语义）
                        Err(crate::error::PksError::TableNotFound(_)) if *if_exists => {}
                        Err(e) => return Err(RouterError::Dsqp(e)),
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // ALTER TABLE → 明确报错（#15 修复）。引擎层零列级改表能力，原先丢给 DataFusion
            // 只会静默失败或误导用户（sql_compat plugin 分支曾返回 success:true 空响应）。
            // 诚实化：返回明确"不支持"，引导用户通过 DSQP schema API 管理表结构。
            if let Statement::AlterTable(..) = stmt {
                return Err(RouterError::DataFusion(
                    datafusion::common::DataFusionError::NotImplemented(
                        "ALTER TABLE 暂不支持：PKS-DB 内核尚无列级改表能力，请通过 DSQP schema API 管理表结构".into(),
                    ),
                ));
            }

            // CREATE TABLE → 接通内核 PksDb::create_table（#16 类型 DDL）。
            // 解析列定义 → 构造 EntityDef → create_table。复用 translator 的类型转译。
            if let Statement::CreateTable(ct) = stmt {
                use crate::entity::{EntityDef, FieldDef};
                use crate::sql_compat::translator::sql_data_type_to_field_type;

                let table_name = leaf_name(&ct.name);
                let mut fields = Vec::new();
                for col in &ct.columns {
                    let field_type = match sql_data_type_to_field_type(&col.data_type) {
                        Ok(ft) => ft,
                        Err(e) => {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!("列 '{}' 类型解析失败: {e}", col.name),
                            )));
                        }
                    };
                    let mut nullable = true;
                    let mut primary_key = false;
                    for opt_def in &col.options {
                        use sqlparser::ast::ColumnOption;
                        match &opt_def.option {
                            ColumnOption::NotNull => nullable = false,
                            ColumnOption::Null => nullable = true,
                            ColumnOption::PrimaryKey(_) => {
                                primary_key = true;
                                nullable = false;
                            }
                            _ => {}
                        }
                    }
                    fields.push(FieldDef {
                        name: col.name.value.clone(),
                        field_type,
                        primary_key,
                        nullable,
                        ..Default::default()
                    });
                }
                let mut entity = EntityDef::default();
                entity.table_name = table_name.clone();
                entity.fields = fields;
                // create_table 会校验表名、注入 _pks_uid、持久化
                self.db.create_table(entity)?;
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // 其余 DDL（CREATE INDEX / DROP 非表对象 / TRUNCATE）→ DataFusion 处理
            match stmt {
                Statement::CreateIndex { .. }
                | Statement::Drop { .. }
                | Statement::Truncate { .. } => {
                    let tables = statement_table_names(stmt);
                    let batches = self.ctx.sql(sql).await?;
                    self.cache
                        .put_execution(sql, Arc::new(batches.clone()), &tables);
                    return Ok(RouteResult::DataFusion(batches));
                }
                _ => {}
            }
        }

        // 🎯 外部表路由决策（双路径数据接入核心，plans/2.dashboard数据导入导出.md Phase 1-3）
        // - 未本地化外部表 → DataFusion 联邦查询路径（委托外部 provider 查询）
        // - 已本地化外部表 / 纯本地表 → 继续尝试 DSQP 转译（已本地化外部表的
        //   ForeignTableProvider.swap_to_local() 已把内部 provider 切换为 PksTableProvider）
        if let Some(stmt) = stmt {
            let tables = statement_table_names(stmt);
            let has_unlocalized_external = tables.iter().any(|t| {
                self.ctx
                    .get_foreign_table_meta(t)
                    .map(|meta_handle| {
                        let localized = meta_handle.read().map(|m| m.localized).unwrap_or(false);
                        !localized
                    })
                    .unwrap_or(false)
            });

            if has_unlocalized_external {
                tracing::info!(
                    tables = ?tables,
                    "查询涉及未本地化的外部表，走 DataFusion 联邦查询路径"
                );
                let batches = self.ctx.sql(sql).await?;
                self.cache
                    .put_execution(sql, Arc::new(batches.clone()), &tables);

                // 路径B：透明查询外部表（DataFusion 联邦查询），
                // 并记录 last_query_at；前端可通过 /api/foreign/localize 手动触发全量本地化。
                if let Some(first) = tables.first() {
                    if let Some(meta_handle) = self.ctx.get_foreign_table_meta(first) {
                        // 先在内存更新 last_query_at，再克隆出 meta 落盘
                        // （落盘到 __foreign_tables，避免重启丢失）
                        let to_persist: Option<ForeignTableMeta> = {
                            if let Ok(mut meta) = meta_handle.write() {
                                meta.last_query_at = Some(chrono::Utc::now().to_rfc3339());
                                Some(meta.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(meta) = to_persist {
                            if let Err(e) =
                                crate::datafusion::persist_foreign_table_meta(&self.db, &meta)
                            {
                                tracing::warn!(
                                    table = %first,
                                    error = %e,
                                    "落盘 last_query_at 失败（内存已更新，重启会丢失）"
                                );
                            }
                        }
                    }
                }

                // 🎯 P2：联邦查询自动按需本地化
                //
                // 查询未本地化外部表后，在后台异步触发 CopyEngine 按查询条件
                // 复制命中数据到 PKS。不阻塞当前查询响应。
                //
                // 设计要点：
                // - 仅对单表 SELECT 的 WHERE 条件触发（多表 JOIN 条件无法映射）
                // - 使用 tokio::spawn detach 到后台，不 await
                // - CopyEngine 内部幂等：已复制的行不会重复（Upsert 模式）
                self.spawn_background_localization(&tables, sql);

                return Ok(RouteResult::DataFusion(batches));
            }
        }

        // PITR 时间旅行（FOR SYSTEM_TIME AS OF）：sqlparser（PksDialect）把该子句解析进
        // `TableFactor::Table.version`。DataFusion 54 的 TableProvider 不消费 version 字段，
        // 所以在进入 DataFusion 之前拦截：从 AST 提取 version → 注入 DsqpRequest.as_of
        // → executor 检测 as_of 走 pitr_scan_as_of 回放分支。
        if let Some(stmt) = stmt {
            if let Some((table, lsn)) = extract_pitr_version(stmt) {
                // 复用 translator 转译 WHERE 等其余部分，再覆盖 table + as_of
                let mut req =
                    crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                        .unwrap_or_else(|_| crate::protocol::DsqpRequest {
                            operation: crate::protocol::DsqpOperation::Select,
                            table: table.clone(),
                            ..Default::default()
                        });
                req.table = table;
                req.as_of = Some(lsn);
                let resp = self.db.execute_async(req).await?;
                return Ok(RouteResult::Dsqp(resp));
            }
        }

        // 简单查询 → 尝试 DSQP 转译
        if let Some(stmt) = stmt {
            if !is_complex_statement(stmt) {
                if let Ok(req) =
                    crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                {
                    // 工作项1：成本感知仲裁。命中 PK/indexed 等值或小表 → DSQP 直译；
                    // 大表无索引全扫 → 不走 DSQP，落到下方 DataFusion（避免潜在负优化）。
                    if self.should_route_to_dsqp(&req) {
                        let resp = self.db.execute_async(req).await?;
                        return Ok(RouteResult::Dsqp(resp));
                    }
                }
            }
        }
        // 复杂查询 / 转译失败 / 解析失败 → DataFusion
        let tables = stmt.map(statement_table_names).unwrap_or_default();
        let batches = self.ctx.sql(sql).await?;
        self.cache
            .put_execution(sql, Arc::new(batches.clone()), &tables);
        Ok(RouteResult::DataFusion(batches))
    }

    /// 工作项1：成本感知仲裁，决定转译出的 DsqpRequest 是否走 DSQP 直译路径。
    ///
    /// - 命中 PK/indexed 等值 → `true`（DSQP 走 O(1) 点查或索引扫描，稳赢 DataFusion）
    /// - 表行数 < [`ROW_THRESHOLD`] → `true`（小表，DataFusion 优化器开销不划算）
    /// - 否则（大表无索引全扫）→ `false`（落到 DataFusion，避免潜在负优化）
    fn should_route_to_dsqp(&self, req: &crate::protocol::DsqpRequest) -> bool {
        // 命中 PK/indexed 等值 → DSQP 稳赢，直接放行
        if self.filter_hits_index(req) {
            return true;
        }
        // 表行数；count 失败时保守当作 0（倾向 DSQP——DF 也无法处理不存在的表）
        let row_count = self.db.storage().count(&req.table).unwrap_or(0);
        row_count < ROW_THRESHOLD
    }

    /// 检查 req.filters 是否命中主键或 indexed 字段。
    /// translator（`translate_select` → `extract_filters_from_expr`）产出**扁平** filters
    /// `{字段名: cond}`（translator.rs:363 `filters.insert(field, value)`），key 即字段名——
    /// 直接遍历 keys 与 EntityDef 的 PK / indexed 字段求交，任一命中即说明能走索引/O(1)
    /// 路径，DSQP 稳赢 DataFusion。
    fn filter_hits_index(&self, req: &crate::protocol::DsqpRequest) -> bool {
        use std::collections::HashSet;
        let Some(entity) = self.db.get_entity(&req.table) else {
            return false;
        };
        let pk_name = entity.primary_key().map(|f| f.name.clone());
        let indexed: HashSet<String> = entity
            .indexed_fields()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        req.filters
            .keys()
            .any(|f| Some(f) == pk_name.as_ref() || indexed.contains(f))
    }

    /// 按 SQL 内容失效缓存（Phase 3）。
    ///
    /// - 数据写（INSERT/UPDATE/DELETE）→ 失效涉及表的缓存条目
    /// - DDL（CREATE/ALTER/DROP/TRUNCATE）→ 清空全部缓存（schema 变更影响全局）
    /// - 读 SQL → no-op
    ///
    /// **应用直写 `PksDb`（不经 router）后应调用此方法**，保证缓存一致性；
    /// 否则依赖 TTL 自然过期（安全网）。
    pub fn invalidate_for_sql(&self, sql: &str) {
        let stmt = crate::sql_compat::parser::parse_sql(sql)
            .ok()
            .and_then(|mut s| if s.len() == 1 { s.pop() } else { None });
        self.apply_invalidation(stmt.as_ref().and_then(write_invalidation_for_stmt));
    }

    /// 应用失效范围（execute / invalidate_for_sql 共用）。
    fn apply_invalidation(&self, scope: Option<InvalidationScope>) {
        match scope {
            Some(InvalidationScope::Tables(ts)) => {
                for t in &ts {
                    self.cache.invalidate_table(t);
                }
            }
            Some(InvalidationScope::All) => self.cache.invalidate_all(),
            None => {}
        }
    }
}

#[cfg(test)]
mod cost_routing_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use serde_json::json;
    use std::collections::HashMap;

    /// 建 users 表（id=PK, status=indexed, name=普通）+ 3 行数据（小表，count < ROW_THRESHOLD）。
    async fn setup() -> Arc<PksDb> {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        db.create_table(EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    indexed: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create_table");

        // 插入 3 行数据
        let storage = db.storage();
        for i in 1..=3i64 {
            let data = HashMap::from([
                ("id".to_string(), json!(i)),
                ("status".to_string(), json!("active")),
                ("name".to_string(), json!(format!("user{i}"))),
            ]);
            storage.insert("users", i, data).expect("insert");
        }

        db
    }

    #[tokio::test]
    async fn should_route_pk_hit_to_dsqp() {
        let db = setup().await;
        let router = PksSqlRouter::new(db);

        // 命中 PK 等值 → DSQP（即使表行数 > ROW_THRESHOLD）
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Select,
            filters: vec![("id".to_string(), json!(1))].into_iter().collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }

    #[tokio::test]
    async fn should_route_indexed_hit_to_dsqp() {
        let db = setup().await;
        let router = PksSqlRouter::new(db);

        // 命中 indexed 等值 → DSQP
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Select,
            filters: vec![("status".to_string(), json!("active"))]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }

    #[tokio::test]
    async fn should_route_small_table_to_dsqp() {
        let db = setup().await;
        let router = PksSqlRouter::new(db);

        // 小表（count < ROW_THRESHOLD）+ 非索引过滤 → DSQP
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Select,
            filters: vec![("name".to_string(), json!("user1"))]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }
}

#[cfg(test)]
mod foreign_table_routing_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use datafusion::arrow::array::{Int64Array, RecordBatch};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::catalog::TableProvider;
    use datafusion::datasource::MemTable;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::{Arc, RwLock};

    /// 构造一个含 2 行数据的 MemTable（schema: id Int64, val Utf8）。
    fn make_mem_table() -> Arc<dyn TableProvider> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(datafusion::arrow::array::StringArray::from(vec!["a", "b"])),
            ],
        )
        .unwrap();
        Arc::new(MemTable::try_new(schema, vec![vec![batch]]).unwrap())
    }

    #[tokio::test]
    async fn route_unlocalized_external_to_datafusion() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(db);

        // 注册**未本地化**外部表（MemTable）
        router
            .ctx
            .register_mem_external_table("ext_data", make_mem_table(), false)
            .expect("register_mem");

        // 查询未本地化外部表 → 必须走 DataFusion 路径
        let result = router.execute("SELECT * FROM ext_data").await.unwrap();
        match result {
            RouteResult::DataFusion(batches) => {
                // 验证数据正确返回（2 行）
                let total: usize = batches.iter().map(|b| b.num_rows()).sum();
                assert_eq!(total, 2, "应从 MemTable 返回 2 行");
            }
            RouteResult::Dsqp(_) => panic!("未本地化外部表不应走 DSQP 路径"),
            RouteResult::DataFusionCacheHit(_) => panic!("首次查询不应命中缓存"),
        }
    }

    #[tokio::test]
    async fn route_localized_external_to_dsqp() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));

        // 在 PKS 本地建同名表 + 插入 1 行
        db.create_table(EntityDef {
            table_name: "ext_data".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "val".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create_table");

        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(1));
        data.insert("val".to_string(), json!("local"));
        db.storage().insert("ext_data", 1, data).expect("insert");

        let router = PksSqlRouter::new(db);

        // 注册**已本地化**外部表（MemTable 有 2 行，但本地 PKS 表只有 1 行）
        router
            .ctx
            .register_mem_external_table("ext_data", make_mem_table(), true)
            .expect("register_mem");

        // 查询已本地化外部表 → 应走 DSQP 路径（查 PKS 本地数据）
        let result = router
            .execute("SELECT * FROM ext_data WHERE id = 1")
            .await
            .unwrap();
        match result {
            RouteResult::Dsqp(resp) => {
                // DSQP 返回的是 PKS 本地数据（1 行，val="local"），不是 MemTable 的 2 行
                assert_eq!(resp.data.len(), 1, "DSQP 应返回本地 PKS 表的 1 行");
            }
            RouteResult::DataFusion(_) => panic!("已本地化外部表应走 DSQP 快路径"),
            RouteResult::DataFusionCacheHit(_) => panic!("首次查询不应命中缓存"),
        }
    }

    #[tokio::test]
    async fn route_pure_local_table_to_dsqp() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));

        // 纯本地表（不注册为外部表）
        db.create_table(EntityDef {
            table_name: "local_tbl".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        })
        .expect("create_table");

        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(42));
        db.storage().insert("local_tbl", 42, data).expect("insert");

        let router = PksSqlRouter::new(db);

        // 查询纯本地表 → DSQP（简单查询 + PK 等值）
        let result = router
            .execute("SELECT * FROM local_tbl WHERE id = 42")
            .await
            .unwrap();
        match result {
            RouteResult::Dsqp(resp) => {
                assert_eq!(resp.data.len(), 1, "应返回 1 行");
            }
            RouteResult::DataFusion(_) => panic!("纯本地表简单查询应走 DSQP 路径"),
            RouteResult::DataFusionCacheHit(_) => panic!("首次查询不应命中缓存"),
        }
    }

    #[tokio::test]
    async fn route_localized_flag_checked_correctly() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(db);

        // 注册外部表
        router
            .ctx
            .register_mem_external_table("ext_tbl", make_mem_table(), false)
            .expect("register_mem");

        // 初始状态：未本地化
        assert!(!router.ctx.is_foreign_table("nonexistent"));
        assert!(router.ctx.is_foreign_table("ext_tbl"));

        // 获取元数据句柄，修改 localized 标志
        let meta = router.ctx.get_foreign_table_meta("ext_tbl").unwrap();
        assert!(!meta.read().unwrap().localized, "初始应为未本地化");

        meta.write().unwrap().localized = true;
        assert!(meta.read().unwrap().localized, "修改后应为已本地化");
    }

    /// B3 回归测试：字符串字面量必须折叠为 '?'，使 `name='alice'` 与 `name='bob'`
    /// 生成相同的 SQL 模式（否则 AST 模式缓存对带字符串谓词的查询命中率≈0）。
    #[test]
    fn extract_sql_pattern_folds_string_literals() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let router = PksSqlRouter::new(Arc::new(db));

        // 两个不同字符串值的查询应产生相同模式
        let p1 = router.extract_sql_pattern("SELECT * FROM users WHERE name = 'alice'");
        let p2 = router.extract_sql_pattern("SELECT * FROM users WHERE name = 'bob'");
        assert_eq!(p1, p2, "字符串字面量必须折叠为 '?'，否则缓存模式无法命中");

        // 数字字面量也应折叠
        let p3 = router.extract_sql_pattern("SELECT * FROM t WHERE id = 1");
        let p4 = router.extract_sql_pattern("SELECT * FROM t WHERE id = 999");
        assert_eq!(p3, p4, "数字字面量必须折叠为 '?'");

        // 结构不同的查询应产生不同模式
        assert_ne!(p1, p3, "结构不同的查询应产生不同模式");

        // 双引号字符串也应折叠
        let p5 = router.extract_sql_pattern("SELECT * FROM users WHERE name = \"alice\"");
        let p6 = router.extract_sql_pattern("SELECT * FROM users WHERE name = \"bob\"");
        assert_eq!(p5, p6, "双引号字符串字面量也必须折叠");

        // 验证折叠后模式包含且仅包含一个 '?'（而非逐字拷贝的字符串内容）
        assert!(
            !p1.contains("alice") && !p1.contains("bob"),
            "模式不应包含原字符串内容: {p1}"
        );
        // 标准模式形如: SELECT * FROM users WHERE name = '?'
        assert_eq!(p1, "SELECT * FROM users WHERE name = '?'");
    }
}

#[cfg(test)]
mod mask_conn_str_tests {
    use super::mask_conn_str;

    #[test]
    fn masks_password_in_pg_conn_str() {
        let masked = mask_conn_str("postgres://admin:secret@db.host:5432/erp");
        assert_eq!(masked, "postgres://admin:***@db.host:5432/erp");
    }

    #[test]
    fn masks_password_in_mysql_conn_str() {
        let masked = mask_conn_str("mysql://root:pass123@10.0.0.1:3306/logs");
        assert_eq!(masked, "mysql://root:***@10.0.0.1:3306/logs");
    }

    #[test]
    fn no_password_unchanged() {
        let masked = mask_conn_str("postgres://admin@db.host:5432/erp");
        assert_eq!(masked, "postgres://admin@db.host:5432/erp");
    }

    #[test]
    fn non_url_passthrough() {
        let path = "/data/orders.csv";
        assert_eq!(mask_conn_str(path), path);
    }
}
