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
    #[error("DSQP execution failed: {0}")]
    Dsqp(#[from] crate::error::PksError),
    #[error("DataFusion execution failed: {0}")]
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
pub fn mask_conn_str(conn_str: &str) -> String {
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
            RouteResult::Dsqp(resp) => {
                // 🔴 列序恢复（basis.slt 实锤 2026-09-05）：DSQP 出口是 HashMap
                //（键序随机），serde_json Map=IndexMap（插入序）——按 HashMap 迭代
                // 序插入 = 列序漂移。按 SELECT 投影序重排 entry（识别失败保留原序，
                // 确定性回退）。见 router_projection.rs 头注释。
                let data = super::router_projection::reorder_rows_by_projection(sql, &resp.data)
                    .unwrap_or(resp.data);
                Ok(data
                    .into_iter()
                    .map(|m| serde_json::Value::Object(m.into_iter().collect()))
                    .collect())
            }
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

        // AST 缓存：键 = 原始 SQL 全文。🔴 原"模式键"（字面量折叠成 ?）把同形
        // 不同值的 SQL 复用成同一棵含旧字面量的 AST——`INSERT VALUES (2,…)`
        // 会执行成缓存的 `(1,…)`（Duplicate PK），`WHERE id=2` 会静默查出
        // `id=1` 的结果（sqllogictest 骨架接入时实锤）。同一文本 ↔ 同一 AST
        // 是健全键；字面量不同 → 键不同 → 重新解析（解析开销本就远小于执行）。
        if let Some(cached_ast) = self.cache.get_ast_pattern(sql) {
            tracing::debug!(sql, "SQL AST 缓存命中，复用解析结果");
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

        // 缓存解析结果（键 = 原始 SQL 全文，见上方注释）
        if let Some(stmt) = stmt {
            self.cache.put_ast_pattern(sql.to_string(), Arc::new(stmt.clone()));
        }

        // 2. 从同一 AST 预计算写/DDL 失效范围
        let write_scope = stmt.and_then(write_invalidation_for_stmt);

        // 3. 路由执行（简单→DSQP，复杂/失败→DataFusion）
        let result = self.route(sql, stmt).await?;

        // 4. 写/DDL 成功 → 失效（无重复解析）
        self.apply_invalidation(write_scope);
        Ok(result)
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
                        Ok(()) => {
                            // 摘除 DF catalog 的 stale 注册：PksTableProvider 持有建注册时的
                            // schema 快照，内核 drop 不碰 DF catalog；不摘的话同名 CREATE 后
                            // register_all 的 table_exist 幂等守卫会跳过重注册，SELECT * 打到
                            // 旧 provider → 旧列集（DuckDB SLT eq_ineq_join 8 条 mismatch 实锤）。
                            // 仅当前会话 ctx；跨会话（TxnSessionRegistry）的 stale 注册由各会话
                            // register_all 时 table_exist 同样遮蔽——多会话 DDL 传播是已知边界。
                            if let Err(e) =
                                self.ctx.session_context().deregister_table(table.clone())
                            {
                                tracing::warn!(
                                    table = %table,
                                    error = %e,
                                    "drop_table 后摘除 DataFusion catalog 注册失败"
                                );
                            }
                        }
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
                        "ALTER TABLE not supported yet: the PKS-DB kernel has no column-level DDL; manage schema via the DSQP schema API".into(),
                    ),
                ));
            }

            // CREATE TABLE → 接通内核 PksDb::create_table（#16 类型 DDL）。
            // 解析列定义 → 构造 EntityDef → create_table。复用 translator 的类型转译。
            if let Statement::CreateTable(ct) = stmt {
                use crate::entity::{EntityDef, FieldDef};
                use crate::sql_compat::translator::sql_data_type_to_field_type;

                /// DEFAULT 表达式 → JSON 字面量（字面量/负数/布尔；函数调用等
                /// 非字面量默认值不支持，返回 None 由 INSERT 缺列按普通缺列处理）
                fn default_expr_to_json(expr: &sqlparser::ast::Expr) -> Option<serde_json::Value> {
                    crate::sql_compat::translator_filters::extract_expr_value(expr)
                        .ok()
                        .flatten()
                }

                let table_name = leaf_name(&ct.name);

                // 🔴 CTAS 写路径（真 bug #6，DuckDB topn/catalog 语料实锤 2026-09-08）：
                // CREATE TABLE AS SELECT 此前与列定义式建表同分支——columns 为空 →
                // 建空壳表后直接 return，AS SELECT 从不执行（数据静默丢失、报成功）。
                // 修：检测 ct.query → 执行 AS SELECT → schema 构造 EntityDef 注册 →
                // batches 经 arrow-json NDJSON 中转保类型灌入（BulkInsert）。
                if let Some(query) = &ct.query {
                    let query_sql = query.to_string();
                    let batches = self.ctx.sql(&query_sql).await?;
                    let schema = batches
                        .first()
                        .map(|b| b.schema())
                        .unwrap_or_else(|| datafusion::arrow::datatypes::SchemaRef::new(datafusion::arrow::datatypes::Schema::empty()));

                    // arrow DataType → FieldType（CTAS schema 推断用）
                    fn arrow_type_to_field_type(dt: &datafusion::arrow::datatypes::DataType) -> Result<crate::entity::field::FieldType, RouterError> {
                        use crate::entity::field::FieldType;
                        use datafusion::arrow::datatypes::DataType as Adt;
                        Ok(match dt {
                            Adt::Int8 | Adt::Int16 | Adt::Int32 | Adt::Int64
                            | Adt::UInt8 | Adt::UInt16 | Adt::UInt32 | Adt::UInt64 => FieldType::I64,
                            Adt::Float32 | Adt::Float64 | Adt::Float16 => FieldType::F64,
                            Adt::Boolean => FieldType::Bool,
                            Adt::Utf8 | Adt::LargeUtf8 | Adt::Utf8View => FieldType::String,
                            Adt::Date32 => FieldType::Date,
                            Adt::Timestamp(_, _) => FieldType::Timestamp,
                            Adt::Decimal128(_, _) | Adt::Decimal256(_, _) => FieldType::Decimal { precision: 38, scale: 9 },
                            // Null 类型（SELECT NULL）与其他未识别类型兜底字符串
                            _ => FieldType::String,
                        })
                    }

                    let mut fields = Vec::new();
                    for f in schema.fields() {
                        let field_type = arrow_type_to_field_type(f.data_type())?;
                        fields.push(FieldDef {
                            name: f.name().clone(),
                            field_type,
                            nullable: f.is_nullable(),
                            ..Default::default()
                        });
                    }
                    let mut entity = EntityDef::default();
                    entity.table_name = table_name.clone();
                    entity.fields = fields;
                    self.db.create_table(entity)?;

                    // 数据灌入：arrow-json NDJSON 中转（保类型：数字/bool/string/null）
                    if !batches.is_empty() {
                        use datafusion::arrow::json::writer::{Writer, WriterBuilder as JsonWriterBuilder};
                        let mut buf = Vec::new();
                        let refs: Vec<&datafusion::arrow::record_batch::RecordBatch> =
                            batches.iter().collect();
                        let mut writer = JsonWriterBuilder::new().build::<_, datafusion::arrow::json::writer::LineDelimited>(&mut buf);
                        writer
                            .write_batches(&refs)
                            .map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::Internal(format!(
                                    "CTAS NDJSON write failed: {e}"
                                )))
                            })?;
                        let ndjson = String::from_utf8(buf).map_err(|e| {
                            RouterError::Dsqp(crate::error::PksError::Internal(format!(
                                "CTAS NDJSON decode failed: {e}"
                            )))
                        })?;
                        let rows: Vec<std::collections::HashMap<String, serde_json::Value>> = ndjson
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .map(serde_json::from_str)
                            .collect::<Result<_, _>>()
                            .map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::Internal(format!(
                                    "CTAS NDJSON parse failed: {e}"
                                )))
                            })?;
                        if !rows.is_empty() {
                            let req = crate::protocol::DsqpRequest {
                                operation: crate::protocol::DsqpOperation::BulkInsert,
                                table: table_name.clone(),
                                data: serde_json::json!(rows),
                                ..Default::default()
                            };
                            self.db.execute_async(req).await?;
                        }
                    }
                    // 写后失效 CTAS 目标表缓存（与列定义式建表口径一致）
                    self.apply_invalidation(Some(InvalidationScope::Tables(vec![table_name])));
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                let mut fields = Vec::new();
                for col in &ct.columns {
                    let field_type = match sql_data_type_to_field_type(&col.data_type) {
                        Ok(ft) => ft,
                        Err(e) => {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!("failed to parse type of column '{}': {e}", col.name),
                            )));
                        }
                    };
                    // 裸标识符折叠小写（对齐 DF enable_ident_normalization），
                    // 带引号保留原样——见 router_utils::normalize_ident 注释
                    let col_name = super::router_utils::normalize_ident(&col.name);
                    let mut nullable = true;
                    let mut primary_key = false;
                    // DEFAULT 列默认值（2026-09-08 实锤修复：此前 ColumnOption::Default
                    // 被丢弃 → FieldDef.default 恒 None → INSERT 缺列时 DSQP 路径
                    // 插 Null（应填默认值）。test_default_not_null 语料 v=NULL/42 差异）
                    let mut default_value: Option<serde_json::Value> = None;
                    for opt_def in &col.options {
                        use sqlparser::ast::ColumnOption;
                        match &opt_def.option {
                            ColumnOption::NotNull => nullable = false,
                            ColumnOption::Null => nullable = true,
                            ColumnOption::PrimaryKey(_) => {
                                primary_key = true;
                                nullable = false;
                            }
                            ColumnOption::Default(expr) => {
                                default_value = default_expr_to_json(expr);
                            }
                            _ => {}
                        }
                    }
                    fields.push(FieldDef {
                        name: col_name,
                        field_type,
                        primary_key,
                        nullable,
                        default: default_value,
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
                    // 注释撒谎清扫（2026-09-09）：DDL 是写语句，不得入执行缓存——
                    // 原实现无条件 put_execution，TTL 内第二次同文 CREATE INDEX
                    // 直接缓存命中跳过执行（索引实际未创建）；且 write_invalidation
                    // 不覆盖 CreateIndex，条目永不失效。DROP/TRUNCATE 此前靠
                    // invalidate_all 侥幸缓解，现统一不缓存（DDL 重放结果无意义）。
                    return self
                        .ctx
                        .sql(sql)
                        .await
                        .map(RouteResult::DataFusion)
                        .map_err(RouterError::DataFusion);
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
                // P2x 修复（吞错回退全表扫描）：原实现转译失败（JOIN/表达式
                // ORDER BY 等必 Err）时 unwrap_or_else 回退成**无 fields 无 filters
                // 的裸 Select**——COUNT(*) FOR SYSTEM_TIME 等复杂查询静默返回该
                // LSN 整表所有行。改为显式报错拒绝。
                let mut req =
                    crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                        .map_err(|e| {
                            datafusion::error::DataFusionError::Execution(format!(
                                "PITR (FOR SYSTEM_TIME AS OF) statement could not be translated; refusing to fall back to a full-table scan: {e}"
                            ))
                        })?;
                req.table = table;
                req.as_of = Some(lsn);
                let resp = self.db.execute_async(req).await?;
                return Ok(RouteResult::Dsqp(resp));
            }
        }

        // 简单查询 → 尝试 DSQP 转译
        if let Some(stmt) = stmt {
            if !is_complex_statement(stmt) {
                // 无列清单 INSERT 需要 schema 列序对位 VALUES（🔴 静默丢数据修复）。
                let schema_lookup = |table: &str| -> Option<Vec<String>> {
                    self.db
                        .entity_graph_handle()
                        .get(table)
                        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                };
                if let Ok(req) = crate::sql_compat::translator::translate_statement_to_dsqp_with_schema(
                    stmt.clone(),
                    &schema_lookup,
                ) {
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
        // P2x 修复（写结果被缓存 → 同文写静默 no-op）：兜底执行不区分读写——
        // 转译失败的 INSERT/UPDATE/DELETE（如 INSERT ... SELECT）真执行后其结果
        // 也被 put_execution，且 statement_table_names 对写语句返回空 Vec（条目
        // 无表键）→ 写失效摸不到它，TTL 内重复执行同文写语句缓存命中直接返回
        // 旧 rows_affected——第二次写根本没发生。只缓存查询，写语句不入执行缓存。
        let is_query = stmt.is_some_and(|s| matches!(s, sqlparser::ast::Statement::Query(_)));
        if is_query {
            self.cache
                .put_execution(sql, Arc::new(batches.clone()), &tables);
        }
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
        // 🔴 视图/CTE 误路由修复（2026-09-08，DuckDB 语料 catalog sweep 实锤）：
        // 表不存在于 entity_graph（视图只在 DataFusion catalog、CTE 甚至不落
        // catalog）时，下方 count().unwrap_or(0) 把它当"空小表"放行 DSQP，
        // executor verify_entity_table 一律 TableNotFound——视图查询本可在
        // DataFusion 执行。非 DSQP 表一律回退 DataFusion。
        if self.db.get_entity(&req.table).is_none() {
            return false;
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

    // 注：原 extract_sql_pattern_folds_string_literals 测试已随 495d077b
    // 删除 extract_sql_pattern() 一并移除——AST 缓存键已改为原始 SQL 全文
    // （修复同形不同值 SQL 串值复放），字面量折叠语义不复存在。

    /// DuckDB SLT sweep（2026-09-07）三刀回归：QUALIFY 曾被判"简单查询"走 DSQP
    /// 转译、子句被静默丢弃（返回未过滤全表）。修复后必须交 DataFusion
    /// （DF55 原生支持 QUALIFY）执行。
    #[tokio::test]
    async fn qualify_routes_to_datafusion() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        db.create_table(EntityDef {
            table_name: "qt".into(),
            fields: vec![
                FieldDef {
                    name: "b".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "c".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create_table");
        let router = PksSqlRouter::new(Arc::clone(&db));
        // 绕过权限门的直写（与同模块既有测试同款）：权限/RLS 行为不在本回归范围
        let storage = db.storage();
        let row = |b: &str, c: i64| {
            let mut d = HashMap::new();
            d.insert("b".to_string(), json!(b));
            d.insert("c".to_string(), json!(c));
            d
        };
        storage.insert("qt", 1, row("A", 1)).expect("insert");
        storage.insert("qt", 2, row("A", 2)).expect("insert");
        storage.insert("qt", 3, row("B", 1)).expect("insert");
        storage.insert("qt", 4, row("B", 2)).expect("insert");

        // QUALIFY row_number()=1 只留每组第一行（2 行）；若走 DSQP 会返回 4 行
        let result = router
            .execute("SELECT * FROM qt QUALIFY row_number() OVER (PARTITION BY b ORDER BY c) = 1")
            .await
            .expect("qualify query");
        let n = match &result {
            RouteResult::DataFusion(batches) => batches.iter().map(|b| b.num_rows()).sum::<usize>(),
            RouteResult::DataFusionCacheHit(batches) => {
                batches.iter().map(|b| b.num_rows()).sum::<usize>()
            }
            RouteResult::Dsqp(_) => panic!("QUALIFY 必须走 DataFusion，不能走 DSQP 转译"),
        };
        assert_eq!(n, 2, "QUALIFY 过滤后应为 2 行，got {n}");
    }

    /// DuckDB SLT eq_ineq_join 8 条 mismatch 回归：DROP TABLE 后 DF catalog 的
    /// stale PksTableProvider 未摘除，同名 CREATE 后 register_all 的 table_exist
    /// 幂等守卫跳过重注册 → SELECT * 读到旧 schema（2 列而非 3 列）。
    #[tokio::test]
    async fn drop_table_then_recreate_selects_new_schema() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));

        let mk = |cols: &str| format!("CREATE TABLE t_drop_recreate ({cols})");
        router.execute(&mk("a INTEGER, b INTEGER")).await.expect("create v1");
        // 直写（权限门不在回归范围，与同模块既有测试同款）
        let mut v1 = HashMap::new();
        v1.insert("a".to_string(), json!(11));
        v1.insert("b".to_string(), json!(1));
        db.storage().insert("t_drop_recreate", 11, v1).expect("insert v1");
        // DF 侧先扫一次，让 stale provider 落进 catalog（复现前提）
        router.execute("SELECT * FROM t_drop_recreate").await.expect("scan v1");

        router.execute("DROP TABLE t_drop_recreate").await.expect("drop");
        router
            .execute(&mk("a INTEGER, b INTEGER, str VARCHAR"))
            .await
            .expect("create v2");
        let mut v2 = HashMap::new();
        v2.insert("a".to_string(), json!(11));
        v2.insert("b".to_string(), json!(1));
        v2.insert("str".to_string(), json!("a"));
        db.storage().insert("t_drop_recreate", 11, v2).expect("insert v2");

        // 修复后：DROP 摘除 stale 注册 → v2 的 3 列可见
        let result = router
            .execute("SELECT * FROM t_drop_recreate")
            .await
            .expect("scan v2");
        match &result {
            RouteResult::DataFusion(batches) => {
                let n_cols = batches.first().map(|b| b.num_columns()).unwrap_or(0);
                assert_eq!(n_cols, 3, "重建后 SELECT * 应见 3 列（新 schema），got {n_cols}");
            }
            RouteResult::DataFusionCacheHit(batches) => {
                let n_cols = batches.first().map(|b| b.num_columns()).unwrap_or(0);
                assert_eq!(n_cols, 3, "缓存命中路径也应见 3 列，got {n_cols}");
            }
            RouteResult::Dsqp(resp) => {
                // 系统列 _pks_uid/_pks_owner 由 SELECT * 语义过滤（hidden/UID 规则），
                // 用户列必须齐 3 个：a/b/str
                let row = resp.data.first().expect("DSQP 应返回 1 行");
                for col in ["a", "b", "str"] {
                    assert!(row.contains_key(col), "DSQP 路径缺列 {col}，实际行: {row:?}");
                }
            }
        }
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
