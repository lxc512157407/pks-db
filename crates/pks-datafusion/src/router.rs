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
    // 无 @：ODBC DSN（odbc://dsn-only）等无 userinfo 形态。保守整段掩码——
    // 分号式凭证串（odbc://dsn;uid=sa;pwd=x）同样无 @，原样返回会把明文凭证
    // 泄进日志/panic。与 foreign_provider 的降级遮蔽版语义对齐：Debug 掩码
    // 宁多掩不漏掩，且两实现不得因 feature 组合不同而输出分歧
    // （conn_without_at_sign 曾因此呈现"假 flaky"）。
    format!("{scheme}***")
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
                // 7-🟠-6: 重排+裁列一体（project_rows_by_projection）——DSQP 出口行
                // 是全列 HashMap，按 SQL 投影语义只出投影列（HTTP/SLT/pgwire 消费面统一）。
                if let Some(rows) =
                    super::router_projection::project_rows_by_projection(sql, &resp.data)
                {
                    return Ok(rows
                        .into_iter()
                        .map(serde_json::Value::Object)
                        .collect());
                }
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
            // 继续原有流程（失败路径先失效再传错，BATCH-45，见下方第 3 步注释）
            let write_scope = stmt
                .and_then(write_invalidation_for_stmt)
                .or_else(|| super::router_utils::copy_scope_from_text(sql));
            let result = match self.route(sql, stmt).await {
                Ok(r) => r,
                Err(e) => {
                    self.apply_invalidation(write_scope);
                    return Err(e);
                }
            };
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

        // 2. 从同一 AST 预计算写/DDL 失效范围（AST 解析失败的方言 COPY——
        // 如 DuckDB `DELIMITER '\t'` sqlparser 拒解析——用文本形态兜底，
        // router_utils::copy_scope_from_text：SQL 文本键缓存感知不到 COPY
        // 改写的外部文件，write_header_default line 36 实锤）
        let write_scope = stmt
            .and_then(write_invalidation_for_stmt)
            .or_else(|| super::router_utils::copy_scope_from_text(sql));

        // 3. 路由执行（简单→DSQP，复杂/失败→DataFusion）
        // BATCH-45：写语句执行失败也必须失效缓存——失败前存储状态可能已变
        // （DDL 半程、分布式部分提交等），`?` 早退会让 SELECT 命中失效前
        // 快照返回旧值（b45 探针断言①钉死）。注：最初归因"DSQP 半程写入
        // （persist_insert_batch 撞键前同批行已落库）"已被 B47 探针证伪
        // （混合批撞键后 pk 集不变，语句原子成立）——本失效是防御性正确，
        // 不依赖该机制。BATCH-49 评审勘误注释。
        let result = match self.route(sql, stmt).await {
            Ok(r) => r,
            Err(e) => {
                self.apply_invalidation(write_scope);
                return Err(e);
            }
        };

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

            // SET 会话变量 no-op 拦截（2026-09-26，MTR 语料三分法挂账收编：
            // v14+tidb 两台账 30 处）。此前 SET 直落 DataFusion，其 SET 只认
            // 自家 `datafusion.execution.*` 命名空间——MySQL 系语句一律报错：
            // `SET [SESSION] TRANSACTION ISOLATION LEVEL X` → "SetTransaction
            // not implemented"；`SET transaction_read_only=0` → "could not
            // find config namespace"。收编语义：隔离级别/只读等事务修饰按
            // no-op 接受（引擎事务模型不受这些提示影响，与 DuckDB 对未知
            // session 变量的宽松面一致），白名单会话变量静默接受。
            if let Statement::Set(set) = stmt {
                use sqlparser::ast::Set;
                let accepted = match set {
                    // SET [SESSION|LOCAL] TRANSACTION ISOLATION LEVEL ... / READ ONLY
                    Set::SetTransaction { .. } => true,
                    // SET var = value：变量名（去 @@/点路径首段）在白名单
                    Set::SingleAssignment { variable, .. } => {
                        let name = variable
                            .0
                            .last()
                            .and_then(|p| p.as_ident())
                            .map(|i| i.value.to_ascii_lowercase())
                            .unwrap_or_default();
                        matches!(
                            name.as_str(),
                            "transaction_read_only"
                                | "tx_read_only"
                                | "transaction_isolation"
                                | "tx_isolation"
                                | "autocommit"
                                | "sql_mode"
                                | "sql_safe_updates"
                                | "sql_select_limit"
                                | "sql_notes"
                                | "sql_warnings"
                                | "foreign_key_checks"
                                | "unique_checks"
                                | "character_set_client"
                                | "character_set_results"
                                | "character_set_connection"
                                | "collation_connection"
                                | "time_zone"
                                | "wait_timeout"
                                | "interactive_timeout"
                                | "net_read_timeout"
                                | "net_write_timeout"
                                | "max_execution_time"
                                | "group_concat_max_len"
                                | "innodb_lock_wait_timeout"
                        )
                    }
                    _ => false,
                };
                if accepted {
                    tracing::debug!(sql, "SET 会话变量 no-op 接受");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // 不在收编面 → 原路径落 DataFusion（保持既有报错行为，不吞未知面）
            }

            // ALTER TABLE → Plan52 实现（RENAME TABLE / RENAME COLUMN / ADD COLUMN）
            if let Statement::AlterTable(alter) = stmt {
                use sqlparser::ast::AlterTableOperation::*;
                let table = leaf_name(&alter.name);
                
                for op in &alter.operations {
                    match op {
                        // 标准语法：ALTER TABLE t RENAME TO t2
                        RenameTable { table_name } => {
                            let new_name = match table_name {
                                sqlparser::ast::RenameTableNameKind::To(new)
                                | sqlparser::ast::RenameTableNameKind::As(new) => leaf_name(new),
                            };
                            tracing::info!(from = %table, to = %new_name, "ALTER TABLE RENAME TO");
                            self.db.alter_table(pks_engine::alter::AlterOp::RenameTable {
                                old: table.clone(),
                                new: new_name.clone(),
                            })?;
                            // DF catalog 同步：摘除旧 provider（stale schema 快照），
                            // 注册新 provider——与 DropTable 分支同款模式（router Drop
                            // 后同名 CREATE 曾因 stale 注册打到旧 provider）。
                            if let Err(e) =
                                self.ctx.session_context().deregister_table(table.clone())
                            {
                                tracing::warn!(error = %e, "alter rename: deregister old table failed");
                            }
                            if let Some(entity) = self.db.entity_graph.get(&new_name) {
                                let entity = std::sync::Arc::new(entity.value().clone());
                                if let Err(e) = self.ctx.register_table(&new_name, entity) {
                                    tracing::warn!(error = %e, "alter rename: register new table failed");
                                }
                            }
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 标准语法：ALTER TABLE t RENAME COLUMN a TO b
                        RenameColumn { old_column_name, new_column_name } => {
                            let old = super::router_utils::normalize_ident(old_column_name);
                            let new = super::router_utils::normalize_ident(new_column_name);
                            tracing::info!(table = %table, from = %old, to = %new, "ALTER TABLE RENAME COLUMN");
                            self.db.alter_table(pks_engine::alter::AlterOp::RenameColumn {
                                table: table.clone(),
                                old,
                                new,
                            })?;
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 标准语法：ALTER TABLE t ADD COLUMN c INT
                        AddColumn { column_def, if_not_exists: _, .. } => {
                            // 列解析（复用 CreateTable 的类型转换）
                            use crate::sql_compat::translator::sql_data_type_to_field_type;
                            let col_name = super::router_utils::normalize_ident(&column_def.name);
                            let field_type = match sql_data_type_to_field_type(&column_def.data_type) {
                                Ok(ft) => ft,
                                Err(e) => {
                                    return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                        format!("ADD COLUMN: failed to parse type of column '{}': {}", col_name, e),
                                    )));
                                }
                            };
                            // 解析列选项（NOT NULL / DEFAULT 等）
                            let mut nullable = true;
                            let mut default_value: Option<serde_json::Value> = None;
                            // BATCH-31：ALTER ADD COLUMN 的自增标记（MySQL 侧
                            // 加自增列的语料形态，保持与 CREATE 循环同口径）
                            let mut auto_increment = false;
                            for opt in &column_def.options {
                                use sqlparser::ast::ColumnOption::*;
                                match &opt.option {
                                    NotNull => nullable = false,
                                    Null => nullable = true,
                                    Default(expr) => {
                                        default_value = crate::sql_compat::translator_filters::extract_expr_value(expr)
                                            .ok()
                                            .flatten();
                                    }
                                    DialectSpecific(tokens) => {
                                        if tokens.iter().any(|t| {
                                            t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                        }) {
                                            auto_increment = true;
                                            nullable = false;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let field = crate::entity::FieldDef {
                                name: col_name.clone(),
                                field_type,
                                nullable,
                                default: default_value,
                                auto_increment,
                                ..Default::default()
                            };
                            tracing::info!(table = %table, column = %col_name, "ALTER TABLE ADD COLUMN");
                            self.db.alter_table(pks_engine::alter::AlterOp::AddColumn {
                                table: table.clone(),
                                field,
                            })?;
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // DROP COLUMN / CHANGE COLUMN：诚实化报错
                        DropColumn { .. } => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    "ALTER TABLE DROP COLUMN not supported yet (Plan53)".into(),
                                ),
                            ));
                        }
                        ChangeColumn { .. } | ModifyColumn { .. } => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    "ALTER TABLE CHANGE/MODIFY COLUMN not supported yet (Plan53)".into(),
                                ),
                            ));
                        }
                        // 其余 ALTER 操作暂不支持
                        _ => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    format!("ALTER TABLE {:?} not supported yet", op).into(),
                                ),
                            ));
                        }
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // MySQL 语法：RENAME TABLE a TO b, c TO d → 循环调用 RenameTable
            if let Statement::RenameTable(renames) = stmt {
                for r in renames {
                    let old = leaf_name(&r.old_name);
                    let new = leaf_name(&r.new_name);
                    tracing::info!(from = %old, to = %new, "RENAME TABLE");
                    self.db.alter_table(pks_engine::alter::AlterOp::RenameTable {
                        old: old.clone(),
                        new: new.clone(),
                    })?;
                    // DF catalog 同步（与 ALTER RENAME TO 同款：摘旧 + 注册新）
                    if let Err(e) = self.ctx.session_context().deregister_table(old.clone()) {
                        tracing::warn!(error = %e, "rename table: deregister failed");
                    }
                    if let Some(entity) = self.db.entity_graph.get(&new) {
                        let entity = std::sync::Arc::new(entity.value().clone());
                        if let Err(e) = self.ctx.register_table(&new, entity) {
                            tracing::warn!(error = %e, "rename table: register new failed");
                        }
                    }
                }
                // 全量缓存失效（RENAME 跨表）
                self.apply_invalidation(Some(InvalidationScope::All));
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // CREATE TABLE → 接通内核 PksDb::create_table（#16 类型 DDL）。
            // 解析列定义 → 构造 EntityDef → create_table。复用 translator 的类型转译。
            if let Statement::CreateTable(ct) = stmt {
                use crate::entity::{EntityDef, FieldDef};
                use crate::sql_compat::translator::sql_data_type_to_field_type;

                // MySQL 分区 DDL 语义校验（BATCH-20）：语料 pinned 的禁型/重复键/
                // MAXVALUE 非末位三类违规必须在**建表前**拒绝——分区子句在
                // parse_sql 层已被剥掉（AST 无分区信息），只有原始 SQL 文本能校验。
                // 放在 parse_sql 层无效：解析失败会落 DF 兜底、DF 方言同样接受
                // 分区语法照样建表（首轮实证 ok -7 假阴性）。
                if let Some(reason) =
                    crate::sql_compat::parser::mysql_partition_violation(sql)
                {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("MySQL partition rule violation: {reason}"),
                    )));
                }

                /// DEFAULT 表达式 → JSON 字面量（字面量/负数/布尔；函数调用等
                /// 非字面量默认值不支持，返回 None 由 INSERT 缺列按普通缺列处理）
                fn default_expr_to_json(expr: &sqlparser::ast::Expr) -> Option<serde_json::Value> {
                    crate::sql_compat::translator_filters::extract_expr_value(expr)
                        .ok()
                        .flatten()
                }

                let table_name = leaf_name(&ct.name);

                // CREATE TABLE ... LIKE 源表（BATCH-22）：克隆源表 schema 建新表
                // （MySQL/Snowflake/Redshift 标准语义）。此前 runner 把
                // `create table like` 当 admin cmd 跳过 → 目标表永不存在 →
                // partition_datatype.slt t2 全部 34 条查询 `No field named`
                // 级联（该文件最大错误簇）。语义：列定义/DEFAULT/NULL/PK 全克隆，
                // 数据不克隆（LIKE 只复结构）。
                if let Some(like_kind) = &ct.like {
                    use sqlparser::ast::CreateTableLikeKind;
                    let like = match like_kind {
                        CreateTableLikeKind::Plain(l) | CreateTableLikeKind::Parenthesized(l) => l,
                    };
                    let src_table = leaf_name(&like.name);
                    let src_entity = self.db.entity_graph.get(&src_table).ok_or_else(|| {
                        RouterError::Dsqp(crate::error::PksError::TableNotFound(format!(
                            "CREATE TABLE {} LIKE: source table '{src_table}' not found",
                            table_name
                        )))
                    })?;
                    // IF NOT EXISTS + 已存在 → 幂等跳过（与普通 CREATE 同口径）
                    if ct.if_not_exists && self.db.table_exists(&table_name) {
                        tracing::debug!(table = %table_name, "CREATE TABLE LIKE IF NOT EXISTS: exists, skipping");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    if self.db.table_exists(&table_name) {
                        return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                            format!(
                                "Catalog Error: Table with name {} already exists!",
                                table_name
                            ),
                        )));
                    }
                    let mut entity = src_entity.value().clone();
                    entity.table_name = table_name.clone();
                    self.db.create_table(entity)?;
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                // 🔴 CTAS 短路守卫（bug #6 修复 + DoS 防护）：
                // 1. IF NOT EXISTS 前置短路：表已存在时不执行 SELECT，直接返回
                // 2. 物化行数上限：range()/generate_series() 等表函数可能生成海量数据，
                //    用 execute_stream 流式计数，超 100 万行直接中止（防内存炸弹）
                //    ——100 万行对应 ~8MB（int64），在安全和攻击之间取得平衡
                if let Some(query) = &ct.query {
                    let query_sql = query.to_string();

                    // 【前置短路】IF NOT EXISTS + 表已存在 → 直接 return，不执行 SELECT
                    if ct.if_not_exists {
                        if self.db.table_exists(&table_name) {
                            tracing::debug!(table = %table_name, "CTAS IF NOT EXISTS: table already exists, skipping");
                            return Ok(RouteResult::DataFusion(vec![]));
                        }
                    }

                    // 【已存在报错】无 IF NOT EXISTS 且表已存在 → Catalog Error
                    // （错误消息对齐 DuckDB SLT 正则：`.*Catalog Error.*already exists.*`）
                    if self.db.table_exists(&table_name) {
                        return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                            format!(
                                "Catalog Error: Table with name {} already exists!",
                                table_name
                            ),
                        )));
                    }

                    // 改用 sql_dataframe + execute_stream 流式计数，防 range() 炸弹
                    const MAX_MATERIALIZE_ROWS: usize = 1_000_000;
                    let df = self.ctx.sql_dataframe(&query_sql).await?;
                    // 逻辑计划 schema 仅作空结果回退（clone 出 DFSchema 副本，
                    // df 本体随后 move 进 execute_stream）
                    let logical_schema = df.schema().clone();
                    let stream = df.execute_stream().await?;
                    use futures::stream::StreamExt;

                    let mut batches = Vec::new();
                    let mut row_count = 0usize;
                    let mut stream = stream;
                    while let Some(batch_result) = stream.next().await {
                        let batch = batch_result?;
                        let batch_rows = batch.num_rows();
                        row_count += batch_rows;
                        if row_count > MAX_MATERIALIZE_ROWS {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!(
                                    "CTAS materialization aborted: row count {} exceeds limit {}",
                                    row_count, MAX_MATERIALIZE_ROWS
                                ),
                            )));
                        }
                        batches.push(batch);
                    }

                    // Schema 取自物理 batches 而非 DataFrame 逻辑计划（2026-09-13，
                    // topn nulls_small loop2 字典序根因）：DF 55 的 UNION 类型统一
                    // 在物理执行层完成——`df.schema()`（逻辑计划）对 `NULL ∪ Int64`
                    // 仍报 Null 类型（探针实证 PROBE-DF-LOGICAL i=Null），落到
                    // arrow_type_to_field_type 的 `_ => String` 兜底把 i 列字符串化
                    // → 排序字典序（0|1|10|11|12）。物理 batch 的 schema 是类型
                    // 统一后的（collect 实证 Int64）。空 batches 时回退逻辑 schema。
                    let schema = batches
                        .first()
                        .map(|b| b.schema())
                        .unwrap_or_else(|| logical_schema.clone().into());
                    fn arrow_type_to_field_type(dt: &datafusion::arrow::datatypes::DataType) -> Result<crate::entity::field::FieldType, RouterError> {
                        use crate::entity::field::FieldType;
                        use datafusion::arrow::datatypes::DataType as Adt;
                        Ok(match dt {
                            Adt::Int8 | Adt::Int16 | Adt::Int32 | Adt::Int64
                            | Adt::UInt8 | Adt::UInt16 | Adt::UInt32 | Adt::UInt64 => FieldType::I64,
                            Adt::Float32 | Adt::Float64 | Adt::Float16 => FieldType::F64,
                            Adt::Boolean => FieldType::Bool,
                            Adt::Utf8 | Adt::LargeUtf8 | Adt::Utf8View => FieldType::String,
                            // BATCH-49R：Binary 族 → Bytes（原落 String 兜底——
                            // CTAS 复制 BIT/VARBINARY 表时列型丢失，后续
                            // a+0 探针变 Utf8+Int64 错，type_bit 259/268/340
                            // 实锤；与 arrow_conv/schema.rs:115 的映射对齐）
                            Adt::Binary | Adt::LargeBinary | Adt::BinaryView
                            | Adt::FixedSizeBinary(_) => FieldType::Bytes,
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

                    // 数据灌入：请求侧 Arrow 载荷直灌（2026-09-15 协议二进制化，
                    // 替代 arrow-json NDJSON 中转）——RecordBatch 直接编 Arrow IPC
                    // → base64 填 `data_arrow`，BulkInsert 消费端解码。三重收益：
                    // ①跳过 JSON 对象树（NDJSON 序列化+parse 四层往返全删）；
                    // ②宽表不再触发 100k 节点门（base64 = 1 节点），原"按节点
                    // 预算切批"（90_000/n 行）退化为纯行数批；③类型经 Arrow schema
                    // 直达（Time/Decimal 保真，不丢 JSON 类型）。
                    // 分批仍按 10_000 行上限切（dispatch 侧行门不动），单批 Arrow
                    // IPC 编码体积由列数据密度决定（≈ JSON 的 1/3~1/10）。
                    if !batches.is_empty() {
                        use base64::Engine as _;
                        use datafusion::arrow::ipc::writer::StreamWriter;
                        const MAX_ROWS_PER_ARROW_BATCH: usize = 10_000;
                        // 预切：单个超过 10k 行的物理 batch 用 slice 零拷贝切开
                        //（read_parquet 等大源单 batch 可达数十万行，整批直发
                        // 会撞 dispatch 侧 10k 行门）。slice 只建 ArrayData 视图，
                        // 不复制列缓冲。
                        let mut sliced: Vec<datafusion::arrow::record_batch::RecordBatch> =
                            Vec::new();
                        for b in &batches {
                            let mut off = 0usize;
                            while off < b.num_rows() {
                                let take =
                                    (b.num_rows() - off).min(MAX_ROWS_PER_ARROW_BATCH);
                                sliced.push(b.slice(off, take));
                                off += take;
                            }
                        }
                        // slice::Iter 无 peek——需 Peekable 包装（分组循环依赖前瞻）
                        let mut batch_iter = sliced.iter().peekable();
                        while batch_iter.peek().is_some() {
                            // 收集至多 10k 行的连续 batch 组，整组一次 IPC 编码
                            let mut group: Vec<
                                &datafusion::arrow::record_batch::RecordBatch,
                            > = Vec::new();
                            let mut group_rows = 0usize;
                            while let Some(b) = batch_iter.peek() {
                                if group_rows + b.num_rows() <= MAX_ROWS_PER_ARROW_BATCH {
                                    group_rows += b.num_rows();
                                    group.push(*b);
                                    batch_iter.next();
                                } else {
                                    break;
                                }
                            }
                            let mut buf = Vec::new();
                            let first = group
                                .first()
                                .ok_or_else(|| {
                                    RouterError::Dsqp(crate::error::PksError::Internal(
                                        "CTAS arrow batch group is empty".into(),
                                    ))
                                })?
                                .schema();
                            let mut writer =
                                StreamWriter::try_new(&mut buf, first.as_ref()).map_err(
                                    |e| {
                                        RouterError::Dsqp(crate::error::PksError::Internal(
                                            format!("CTAS arrow stream init failed: {e}"),
                                        ))
                                    },
                                )?;
                            for b in &group {
                                writer.write(b).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::Internal(
                                        format!("CTAS arrow write failed: {e}"),
                                    ))
                                })?;
                            }
                            writer.finish().map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::Internal(
                                    format!("CTAS arrow finish failed: {e}"),
                                ))
                            })?;
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
                            let req = crate::protocol::DsqpRequest {
                                operation: crate::protocol::DsqpOperation::BulkInsert,
                                table: table_name.clone(),
                                data_arrow: Some(b64),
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
                // BATCH-31 双根因补丁（探针 diag_auto_increment SCHEMA 直查实锤）：
                // ①表级 `PRIMARY KEY (a)` 约束从未回填列位（router 不读
                //   ct.constraints）——t5 实测 a(pk=false)。预扫描表级约束，
                //   命中列置 primary_key+not null。
                // ②PksDialect（PG 系）把列级 AUTO_INCREMENT 当普通标识符**静默
                  // 吞掉**（大写标准形态 t7 实测 options 空）——AST 不可信时用
                //   原始 SQL 文本回查该列名后是否随 AUTO_INCREMENT 词。
                use std::collections::HashSet as B31Set;
                let mut table_pk_cols: B31Set<String> = B31Set::new();
                for constraint in &ct.constraints {
                    if let sqlparser::ast::TableConstraint::PrimaryKey(pk) = constraint {
                        for c in &pk.columns {
                            // IndexColumn.column: OrderByExpr——裸列形态取其 expr 文本
                            // （PK 列清单几乎全是裸 Ident；表达式列不做引号区分）
                            let raw = c.column.expr.to_string();
                            let norm = raw.trim_matches(|ch| ch == '`' || ch == '"');
                            if raw.starts_with('`') || raw.starts_with('"') {
                                table_pk_cols.insert(norm.to_string());
                            } else {
                                table_pk_cols.insert(norm.to_ascii_lowercase());
                            }
                        }
                    }
                }
                let sql_upper = sql.to_ascii_uppercase();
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
                    // 表级 PRIMARY KEY (col) 回填（BATCH-31 根因①）
                    if table_pk_cols.contains(&col_name) {
                        primary_key = true;
                        nullable = false;
                    }
                    // DEFAULT 列默认值（2026-09-08 实锤修复：此前 ColumnOption::Default
                    // 被丢弃 → FieldDef.default 恒 None → INSERT 缺列时 DSQP 路径
                    // 插 Null（应填默认值）。test_default_not_null 语料 v=NULL/42 差异）
                    let mut default_value: Option<serde_json::Value> = None;
                    // BATCH-31：MySQL AUTO_INCREMENT 落 DialectSpecific(Vec<Token>)
                    let mut auto_increment = false;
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
                            ColumnOption::DialectSpecific(tokens) => {
                                if tokens.iter().any(|t| {
                                    t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                }) {
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                            _ => {}
                        }
                    }
                    // BATCH-31 根因②：PksDialect 吞掉列级 AUTO_INCREMENT 时
                    // （options 无 DialectSpecific 标记），文本回查兜底——
                    // `colname <type> ... AUTO_INCREMENT` 形态（词边界）。
                    if !auto_increment
                        && sql_upper.contains("AUTO_INCREMENT")
                    {
                        let col_up = col_name.to_ascii_uppercase();
                        if let Some(pos) = sql_upper.find(&col_up) {
                            let after = &sql_upper[pos + col_up.len()..];
                            if let Some(sep) = after.find("AUTO_INCREMENT") {
                                // 中间只允许类型/约束 token（无逗号/闭括号跨越）
                                let between = &after[..sep];
                                if !between.contains(',') && !between.contains(')') {
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                        }
                    }
                    fields.push(FieldDef {
                        name: col_name,
                        field_type,
                        primary_key,
                        nullable,
                        default: default_value,
                        auto_increment,
                        ..Default::default()
                    });
                }
                let mut entity = EntityDef::default();
                entity.table_name = table_name.clone();
                entity.fields = fields;
                // IF NOT EXISTS 短路：表已存在时不执行 CREATE，直接返回（BATCH-13 第七批）
                if ct.if_not_exists && self.db.table_exists(&entity.table_name) {
                    tracing::debug!(table = %entity.table_name, "CREATE TABLE IF NOT EXISTS: table already exists, skipping");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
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
        } else {
            // Phase 3c ②（plan55）：DF 通道 DML（provider 直写 storage）不经
            // DSQP dispatch 的写后失效——executor 侧 cache_manager/generation
            // 不感知 → 写前预热的同文 SELECT 命中陈旧缓存回放旧值（storage 已
            // 新、DSQP 读旧的双源不一致）。表名取 write_invalidation_for_stmt
            // 口径（statement_table_names 对写语句恒空）。
            if let Some(super::router_utils::InvalidationScope::Tables(ts)) =
                stmt.and_then(write_invalidation_for_stmt)
            {
                for t in &ts {
                    self.db.executor.invalidate_table_external(t);
                }
            }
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
    use crate::auth::{Principal, scope_principal};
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

    /// B47 探针：DROP TABLE 后幽灵行检查（delete/10000 差集溯源）
    /// 双向撕裂统一根因候选：第二轮 INSERT（新表）从 pk=2347 起撞键
    /// ——新表空表不撞键，撞的是 DROP 未清的幽灵行。
    #[tokio::test]
    async fn b47_probe_drop_table_ghost_rows() {
        use crate::auth::{Principal, scope_principal};
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        db.create_table(EntityDef {
            table_name: "g".into(),
            fields: vec![
                FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        }).expect("create");
        let router = PksSqlRouter::new(Arc::clone(&db));
        let exec = |sql: &'static str| {
            scope_principal(Some(Principal::super_admin("b47")), async { router.execute(sql).await })
        };
        // 批量写入 100 行（触发批量通道），然后 DROP + 重建 + 单行 INSERT 同 pk
        for i in 0..100 {
            exec(Box::leak(format!("INSERT INTO g VALUES ({i}, {i})").into_boxed_str())).await.expect("ins");
        }
        exec("DROP TABLE g").await.expect("drop");
        db.create_table(EntityDef {
            table_name: "g".into(),
            fields: vec![
                FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        }).expect("recreate");
        let r = exec("INSERT INTO g VALUES (5, 55)").await;
        eprintln!("B47-GHOST 重插同 pk 结果: {:?}", r.as_ref().map(|_| "Ok").map_err(|e| e.to_string()));
        assert!(r.is_ok(), "新表重插 pk=5 必须成功（空表无幽灵行）: {r:?}");
        let rows = exec("SELECT pk, v FROM g").await.expect("rows");
        eprintln!("B47-GHOST 全表: {}", route_rows(&rows));
        // COUNT 双跑：同一 SQL 第二次（AST/执行缓存命中路径）vs 不同形 SQL
        let c1 = exec("SELECT COUNT(*) FROM g").await.expect("c1");
        eprintln!("B47-GHOST count(*) #1: {}", route_rows(&c1));
        // 变体查询撤注：WHERE pk>=0 形态踩空表 non-nullable 既有怪癖
        // （Arrow InvalidArgumentError，与幽灵行无关，不在此混淆断言）
        // 存储侧直查绕过 DF：用 SUM 聚合替代 COUNT 对比
        let s1 = exec("SELECT SUM(1) FROM g").await.expect("s1");
        eprintln!("B47-GHOST SUM(1): {}", route_rows(&s1));
    }

    /// B45 探针：重复主键 INSERT 报错后的半程写入检查
    /// （index/delete/10000 残留行非确定性——全量跑 5184/单文件 5171——
    /// 假设：Duplicate primary key 报错时行已入 storage 未回滚）
    #[tokio::test]
    async fn b45_probe_dup_pk_insert_rollback() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        db.create_table(EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        })
        .expect("create_table");
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        // RBAC fail-closed：与 runner 同模式 super_admin 执行（探针测回滚非权限）
        let exec = |sql: &'static str| {
            scope_principal(Some(Principal::super_admin("b45-probe")), async {
                router.execute(sql).await
            })
        };

        exec("INSERT INTO t VALUES (1, 'a')").await.expect("insert1");
        let r = exec("INSERT INTO t VALUES (1, 'dup')").await;
        eprintln!("B45-DUP insert2 result: {:?}", r.as_ref().map(|_| "Ok(?)").map_err(|e| e.to_string()));
        let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count");
        eprintln!("B45-DUP count after dup insert: {}", route_rows(&cnt));
        // 重复插入 10 次放大信号
        for _ in 0..10 {
            let _ = exec("INSERT INTO t VALUES (1, 'dup')").await;
        }
        let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count2");
        eprintln!("B45-DUP count after 11 dup inserts: {}", route_rows(&cnt));

        // B45 关键场景：多值行 INSERT 批次，批内与已有行冲突——冲突点之后
        // 的同批新行（3,4,5）是否落库（半程写入检查；语料 delete/10000 的
        // INSERT 均为多值行形态，残留 51 行的强嫌疑路径）
        let r = exec("INSERT INTO t VALUES (3,'c'),(1,'dup'),(4,'d'),(5,'e')").await;
        eprintln!("B45-BATCH mixed insert result: {:?}", r.as_ref().map(|_| "Ok").map_err(|e| e.to_string()));
        let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count3");
        let n = match &cnt {
            RouteResult::Dsqp(r) => r.data.first().and_then(|m| m.values().next().cloned()).and_then(|v| v.as_i64()),
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                use datafusion::arrow::array::AsArray;
                b.first().and_then(|batch| batch.column(0).as_primitive::<datafusion::arrow::datatypes::Int64Type>().iter().next().flatten())
            }
            _ => None,
        };
        // BATCH-45 断言①（缓存污染修复）：失败写语句后的 SELECT 不得命中
        // 失效前快照——无论半程写入语义如何裁决，读到的必须是存储实时状态
        assert!(n.is_some(), "count(*) 必须可解出数值: {cnt:?}");
        eprintln!("B45-BATCH count after mixed batch = {n:?}（缓存修复后=存储实态）");

        // BATCH-47 断言②（语句原子性契约）：混合批撞键报错后 pk 集必须不变。
        // B47 修正：原"半程写入 count=4"系算术归因错误（4=1+后续干净批 3 行，
        // 读数时机混淆）；缓存修复后实时 count=1。原子性钉死为契约防回归。
        let pks = exec("SELECT pk FROM t").await.expect("pk-set");
        let pk_set: Vec<String> = match &pks {
            RouteResult::Dsqp(r) => r
                .data
                .iter()
                .map(|m| {
                    m.values()
                        .next()
                        .map(|v| v.to_string())
                        .unwrap_or_default()
                })
                .collect(),
            other => vec![route_rows(other)],
        };
        eprintln!("B47-ATOMIC pk set after mixed-batch error: {pk_set:?}");
        assert_eq!(
            pk_set,
            vec!["1".to_string()],
            "混合批报错后 pk 集必须保持 [1]（语句原子性）: {pk_set:?}"
        );

        // 场景 B：无冲突大批（应全落）
        let r = exec("INSERT INTO t VALUES (10,'x'),(11,'y'),(12,'z')").await;
        eprintln!("B45-BATCH clean batch result: {:?}", r.as_ref().map(|_| "Ok").map_err(|e| e.to_string()));
        let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count4");
        eprintln!("B45-BATCH count after clean batch (期望随上一步结果): {}", route_rows(&cnt));
    }

    /// BATCH-44 探针：sqlite mismatch 三形态引擎行为实证
    /// （slt-ledger-night-sqlite 明细的三个 top 模板，引擎返回 vs SQLite 语义）
    #[tokio::test]
    async fn b44_probe_sqlite_mismatch_forms() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        db.create_table(EntityDef {
            table_name: "tab0".into(),
            fields: vec![
                FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
                FieldDef { name: "col0".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "col1".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "col2".into(), field_type: FieldType::String, ..Default::default() },
                FieldDef { name: "col3".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "col4".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "col5".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        })
        .expect("create_table");
        let storage = db.storage();
        // slt_good_0.test 的真实 tab0 全 10 行（index/random/10 语料原数据）
        let rows: [(i64, f64, &str, i64, f64, &str); 10] = [
            (698, 169.42, "apdbu", 431, 316.15, "sqvis"),
            (538, 676.36, "fuqeu", 514, 685.97, "bgwrq"),
            (90, 205.26, "yrrzx", 123, 836.88, "kpuhc"),
            (620, 864.8, "myrdv", 877, 820.98, "oxkuv"),
            (754, 677.3, "iofrg", 67, 665.49, "bzqba"),
            (107, 710.19, "lhfro", 286, 504.28, "kwwsg"),
            (904, 193.16, "eozui", 48, 698.55, "ejyzs"),
            (606, 650.64, "ovmce", 417, 962.43, "dvkbh"),
            (535, 18.11, "ijika", 630, 489.63, "hpnyu"),
            (501, 776.40, "cvygg", 725, 75.5, "etlyv"),
        ];
        for (i, (c0, c1, c2, c3, c4, c5)) in rows.into_iter().enumerate() {
            let data = HashMap::from([
                ("pk".to_string(), json!(i as i64)),
                ("col0".to_string(), json!(c0)),
                ("col1".to_string(), json!(c1)),
                ("col2".to_string(), json!(c2)),
                ("col3".to_string(), json!(c3)),
                ("col4".to_string(), json!(c4)),
                ("col5".to_string(), json!(c5)),
            ]);
            storage.insert("tab0", i as i64, data).expect("insert");
        }
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));

        // 形态 1：一元加列引用（+col 恒等；本测试 tab0 10 行全非空 → 10 行；
        // 语料 pinned 期望"3 行"系生成器环境行数，B44 台账已归语料错）
        // BATCH-49：探针升级为值断言（SQLite 实跑口径逐形态钉死）
        let r = router
            .execute("SELECT ALL col2 FROM tab0 WHERE + col0 IS NOT NULL")
            .await
            .expect("exec1");
        let p1 = route_rows(&r);
        eprintln!("B44-P1 routes={:?} rows={}", route_kind(&r), p1);
        assert!(p1.starts_with("10 rows: "), "P1 +col0 IS NOT NULL 恒真 → 10 行: {p1}");

        // 形态 2：NOT NULL IS NOT NULL（NOT(false)=true → 全表 10 行；
        // sqlparser 树根=NOT，见 parser.rs b44 探针的 AST 断言）
        let r = router
            .execute("SELECT col2 AS col2 FROM tab0 WHERE NOT NULL IS NOT NULL")
            .await
            .expect("exec2");
        let p2 = route_rows(&r);
        eprintln!("B44-P2 routes={:?} rows={}", route_kind(&r), p2);
        assert!(p2.starts_with("10 rows: "), "P2 NOT(NULL IS NOT NULL)=true → 全表: {p2}");

        // 形态 3：IN (+col0) 一元加在 IN 列表（逐行 col3 IN 同行 col0；
        // 10 行数据无 col3==col0 → 0 行）
        let r = router
            .execute("SELECT col5 FROM tab0 WHERE (col3) IN (+col0)")
            .await
            .expect("exec3");
        let p3 = route_rows(&r);
        eprintln!("B44-P3 routes={:?} rows={}", route_kind(&r), p3);
        assert!(p3.starts_with("0 rows"), "P3 无 col3==col0 行 → 0 行: {p3}");

        // 形态 4：NOT BETWEEN NULL（三值逻辑：99>=NULL=NULL，NULL AND false=false
        // → NOT→true 仅 col1<99 行命中；SQLite 实跑=1 行 hpnyu）
        let r = router
            .execute("SELECT col5 FROM tab0 WHERE ( 99 ) NOT BETWEEN ( NULL ) AND col1")
            .await
            .expect("exec4");
        let p4 = route_rows(&r);
        eprintln!("B44-P4 routes={:?} rows={}", route_kind(&r), p4);
        assert!(
            p4.starts_with("1 rows: ") && p4.contains("hpnyu"),
            "P4 仅 col1=18.11 行（NULL AND false=false → true）→ 1 行 hpnyu: {p4}"
        );

        // 形态 5：拆解 BETWEEN 本体（99 BETWEEN NULL AND 18.11 → NULL AND false
        // =false 排除；其余 NULL AND true=NULL 排除 → 0 行）
        let r = router
            .execute("SELECT col5 FROM tab0 WHERE 99 BETWEEN ( NULL ) AND col1")
            .await
            .expect("exec5");
        let p5 = route_rows(&r);
        eprintln!("B44-P5 routes={:?} rows={}", route_kind(&r), p5);
        assert!(p5.starts_with("0 rows"), "P5 BETWEEN NULL 无 true 行: {p5}");

        // 形态 6：纯三值 OR（NULL OR col0>900：仅 904 行 true，其余 NULL → 1 行）
        let r = router
            .execute("SELECT col5 FROM tab0 WHERE NULL OR col0 > 900")
            .await
            .expect("exec6");
        let p6 = route_rows(&r);
        eprintln!("B44-P6 routes={:?} rows={}", route_kind(&r), p6);
        assert!(
            p6.starts_with("1 rows: ") && p6.contains("ejyzs"),
            "P6 仅 col0=904 行 → 1 行 ejyzs: {p6}"
        );

        // 形态 7-12：六族引擎 bug 候选（SQLite 逐值对比，B44 深挖）
        let probes: [(&str, &str); 6] = [
            ("P7-6421a131", "SELECT ALL - col0, col2 AS col0 FROM tab0 WHERE - 64 NOT BETWEEN NULL AND - - col0 * + - 25 + + 96"),
            ("P8-eaadc6b2", "SELECT - col3 col2, col5 FROM tab0 AS cor0 WHERE NOT ( NOT col5 IS NOT NULL )"),
            ("P9-1774b201", "SELECT ALL - ( - 24 ) + - 10 + - 36 + + col3 AS col0, col2 col1 FROM tab0 AS cor0 WHERE NOT - 1 BETWEEN - col0 AND - col3 * 26"),
            ("P10-3e5b7a20", "SELECT ALL + 98, col2 FROM tab0 WHERE NOT + 56 >= col0"),
            ("P11-c28bfbaa", "SELECT CAST ( NULL AS INTEGER ), col2 AS col2 FROM tab0 AS cor0 WHERE NULL IS NULL"),
            ("P12-599841a1", "SELECT ALL col2 AS col0, + 24 AS col4 FROM tab0 WHERE NULL IS NULL"),
        ];
        for (tag, sql) in probes {
            let r = router.execute(sql).await.expect(tag);
            eprintln!("B44-{tag} routes={:?} rows={}", route_kind(&r), route_rows(&r));
        }
    }

    fn route_kind(r: &RouteResult) -> String {
        match r {
            RouteResult::Dsqp(_) => "Dsqp".to_string(),
            RouteResult::DataFusion(_) => "DataFusion".to_string(),
            other => format!("{other:?}").chars().take(30).collect(),
        }
    }

    fn route_rows(r: &RouteResult) -> String {
        match r {
            RouteResult::Dsqp(resp) => {
                let n = resp.data.len();
                let sample: Vec<String> = resp
                    .data
                    .iter()
                    .take(12)
                    .map(|m| {
                        m.values()
                            .map(|v| v.to_string())
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .collect();
                format!("{n} rows: {sample:?}")
            }
            RouteResult::DataFusion(batches) => {
                use datafusion::arrow::util::pretty::pretty_format_batches;
                let n: usize = batches.iter().map(|b| b.num_rows()).sum();
                let pretty = pretty_format_batches(batches)
                    .map(|s| s.to_string().replace('\n', " || "))
                    .unwrap_or_else(|e| format!("fmt err {e}"));
                format!("{n} rows: {pretty}")
            }
            _ => "?".to_string(),
        }
    }

    /// 探针 4（2026-09-13）：inf 字符串 cast 缺陷复现——
    /// `INSERT INTO floats VALUES ('INF')` 入 FLOAT 列后 `WHERE f='inf'::FLOAT`
    /// 查不到行（infinity_test 8 条）。两段嫌疑：①INSERT 链 'INF' 字符串→F64
    /// 落库形态；②WHERE 'inf'::FLOAT 字面量 cast。DuckDB 语义：两者都产生
    /// f64::INFINITY，等值命中。
    /// f64::INFINITY，等值命中。
    #[tokio::test]
    async fn probe_write_header_option() {
        // 探针（2026-09-13）：DF COPY TO CSV 的 OPTIONS ('format.has_header'
        // 'true') 是否真写 header 行——write_header_default 语料链定位。
        let native = datafusion::prelude::SessionContext::new();
        native
            .sql("CREATE TABLE t(a INTEGER) AS VALUES (1), (2)")
            .await
            .expect("create");
        // DF 语法不允许 CTAS+INSERT 混用，直接用 VALUES 建表再 COPY
        // 三形态对比定位：哪个 OPTIONS 形态导致文件未写
        for (tag, opt_sql) in [
            ("no-options", "COPY (SELECT 1 AS a) TO 'probe_a.csv'"),
            (
                "delimiter-only",
                "COPY (SELECT 1 AS a) TO 'probe_b.csv' OPTIONS ('format.delimiter' '|')",
            ),
            (
                "with-header",
                "COPY (SELECT 1 AS a) TO 'probe_c.csv' STORED AS CSV OPTIONS ('format.has_header' 'true')",
            ),
        ] {
            let _ = std::fs::remove_file(format!("probe_{tag}.csv"));
            match native.sql(opt_sql).await {
                Err(e) => eprintln!("PROBE3 {tag}: ERR {e}"),
                Ok(_) => {
                    let body = std::fs::read_to_string(format!("probe_{tag}.csv"))
                        .unwrap_or_else(|e| format!("READ-ERR {e}"));
                    eprintln!("PROBE3 {tag}: OK content={body:?}");
                }
            }
        }
    }

    /// 探针 4（2026-09-13）：write_header_default 链——COPY TO WITH (DELIMITER
    /// '\t', HEADER 0) 写出无 header 文件（1, 2, NULL-empty），read header=0
    /// 应得 3 行（1, 2, NULL）。定位当前实现实际输出。
    #[tokio::test]
    async fn probe_write_header_chain() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        for sql in [
            "create table t (a integer)",
            "insert into t values (1),(2),(NULL)",
            "COPY t TO 'target/probe_wh.tsv' WITH (DELIMITER '\t')",
        ] {
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("probe")),
                async { router.execute(sql).await },
            )
            .await
            .expect("setup");
        }
        eprintln!(
            "PROBE-FILE={}",
            std::fs::read_to_string("target/probe_wh.tsv")
                .unwrap_or_else(|e| format!("ERR {e}"))
        );
        let out = router
            .execute_rows("select * from read_csv_auto('target/probe_wh.tsv', header = 0)")
            .await
            .expect("read");
        eprintln!("PROBE-READ rows={} {:?}", out.len(), out);
        // DuckDB COPY TO 默认写 header（write_header_default.test pinned：a,1,2,NULL
        // 4 行——header a 作为数据行 + 1, 2 + NULL 空行）
        assert_eq!(out.len(), 4, "expected 4 rows (header a + 1, 2 + NULL)");
        // 列名对齐 DuckDB 无 header 自动命名：column0（0 基，read_csv_table_fn.rs
        // 命名规则注释——arrow infer 旧 1 基 column_1 已改）。JSON 值序列化：
        // 字符串带引号，NULL → null。
        assert_eq!(
            out.iter()
                .map(|r| r.get("column0").map(|v| v.to_string()).unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["\"a\"", "\"1\"", "\"2\"", "null"],
            "read should return 4 rows: a, 1, 2, null (header as data)"
        );
    }

    /// 回归（BATCH-11，2026-09-21）：runner 双 apply_record 吞错修复的引擎侧
    /// 半边锚点——`create table t1 (a bit)` 必须真实建表成功（BIT→String 映射），
    /// select 可查回行。此前 BIT 落 `_ => Err` → CREATE 报错被 runner 吞成
    /// 假 ok → 表不存在级联。本测试直连 router 全链（parse→route→create_table）。
    #[tokio::test]
    async fn regression_mysql_bit_create_and_select() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        for sql in [
            "drop table if exists t1",
            "create table t1 (a bit)",
            "insert into t1 values ('1')",
        ] {
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("regress")),
                async { router.execute(sql).await },
            )
            .await
            .expect("setup sql should succeed");
        }
        assert!(
            db.get_entity("t1").is_some(),
            "BIT 列建表后表必须存在于 entity_graph"
        );
        let rows = router
            .execute_rows("select * from t1")
            .await
            .expect("select on bit table");
        assert_eq!(rows.len(), 1, "insert 的行必须可查回");
    }

    /// 回归（BATCH-11，2026-09-21）：MySQL PARTITION BY DDL 全链——四级
    /// fallback 解析后 router 必须真实建表（分区降级单表语义）。
    /// 此前三方言全拒 → stmt=None 落 DF → DF 拒收 → 表建不出级联。
    #[tokio::test]
    async fn regression_mysql_partition_ddl_creates_table() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        for sql in [
            "drop table if exists t1",
            "create table t1 (a bit not null) partition by key (a)",
        ] {
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("regress")),
                async { router.execute(sql).await },
            )
            .await
            .expect("partition DDL 应降级建表成功");
        }
        assert!(
            db.get_entity("t1").is_some(),
            "PARTITION BY KEY 建表后表必须存在于 entity_graph"
        );
    }

    /// 探针 5（2026-09-14）：HEADER 0 全链——写端文件字节 + 读端行数一锤定音。
    /// `COPY t TO ... WITH (DELIMITER '\t', HEADER 0)` 须落盘无 header 文件
    /// （3 行：1, 2, NULL-empty），`read_csv_auto(..., header = 0)` 须得 3 行。
    #[tokio::test]
    async fn probe_write_header_zero_chain() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        for sql in [
            "create table t (a integer)",
            "insert into t values (1),(2),(NULL)",
            "COPY t TO 'target/probe_wh0.tsv' WITH (DELIMITER '\t', HEADER 0)",
        ] {
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("probe")),
                async { router.execute(sql).await },
            )
            .await
            .expect("setup");
        }
        let file = std::fs::read_to_string("target/probe_wh0.tsv").expect("file exists");
        eprintln!("PROBE-FILE-BYTES={file:?}");
        assert!(
            !file.starts_with('a'),
            "HEADER 0 must not write header line, got {file:?}"
        );
        let out = router
            .execute_rows("select * from read_csv_auto('target/probe_wh0.tsv', header = 0)")
            .await
            .expect("read");
        eprintln!("PROBE-READ rows={} {:?}", out.len(), out);
        assert_eq!(out.len(), 3, "expected 3 rows, got {out:?}");
    }

    /// 探针 6（2026-09-15）：header 列名错位族——no_header.csv 无 header，
    /// DuckDB 自动列名 column0/column1（0 起），arrow infer 生成 column_1
    /// （1 起）——SELECT column0 的实际行为定位。
    #[tokio::test]
    async fn probe_header_column_naming() {
        let path =
            "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/no_header.csv";
        if !std::path::Path::new(path).is_file() {
            eprintln!("PROBE-HCN SKIP: corpus data not found");
            return;
        }
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        for sql in [
            "CREATE TABLE test AS SELECT * FROM read_csv_auto('F:/datachain/pks-corpus/external/duckdb-data/csv/auto/no_header.csv')",
        ] {
            let out = crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("probe")),
                async { router.execute(sql).await },
            )
            .await;
            eprintln!("PROBE-HCN stmt out={out:?}");
        }
        let rows = router
            .execute_rows("SELECT * FROM test")
            .await
            .expect("select all");
        eprintln!("PROBE-HCN select-all rows={rows:?}");
        let by_name = router
            .execute_rows("SELECT column0 FROM test")
            .await;
        eprintln!("PROBE-HCN select-column0={by_name:?}");
        // 时间提升链实证：t 列应 Time64 → typeof TIME
        let tpath = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/time_date_timestamp.csv";
        if std::path::Path::new(tpath).is_file() {
            let ctas_t = format!(
                "CREATE TABLE td AS SELECT * FROM read_csv_auto('{tpath}')"
            );
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("probe")),
                async { router.execute(&ctas_t).await },
            )
            .await
            .expect("ctas td");
            let types = router
                .execute_rows("SELECT typeof(t), typeof(d), typeof(ts) FROM td LIMIT 1")
                .await
                .expect("typeof");
            eprintln!("PROBE-HCN td-types={types:?}");
            let vals = router
                .execute_rows("SELECT t, d, ts FROM td ORDER BY a LIMIT 1")
                .await
                .expect("vals");
            eprintln!("PROBE-HCN td-vals={vals:?}");
        }
        // mm-dd-yyyy 形态文件 detect 诊断
        let mpath = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/time_date_timestamp_mm-dd-yyyy.csv";
        if std::path::Path::new(mpath).is_file() {
            let content = std::fs::read_to_string(mpath).unwrap();
            let schema = datafusion::arrow::csv::reader::Format::default()
                .with_header(true)
                .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
                .unwrap()
                .0;
            eprintln!("PROBE-HCN arrow-infer-types={:?}", schema.fields().iter().map(|f| f.data_type().clone()).collect::<Vec<_>>());
            let ctas_m = format!(
                "CREATE TABLE tdm AS SELECT * FROM read_csv_auto('{mpath}')"
            );
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("probe")),
                async { router.execute(&ctas_m).await },
            )
            .await
            .expect("ctas tdm");
            let types_m = router
                .execute_rows("SELECT typeof(d), typeof(ts) FROM tdm LIMIT 1")
                .await
                .expect("typeof m");
            eprintln!("PROBE-HCN tdm-types={types_m:?}");
            let vals_m = router
                .execute_rows("SELECT d, ts FROM tdm ORDER BY a LIMIT 1")
                .await
                .expect("vals m");
            eprintln!("PROBE-HCN tdm-vals={vals_m:?}");
        }
    }

    /// 探针 7（2026-09-15）：normalize_names 族——header `A,B,C` 大写列名，
    /// SELECT a/b/c（小写）期望有值，实得全 NULL。锁 CTAS 后表列名形态。
    #[tokio::test]
    async fn probe_normalize_names() {
        let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/normalize_names_1.csv";
        if !std::path::Path::new(path).is_file() {
            eprintln!("PROBE-NN SKIP: corpus data not found");
            return;
        }
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        let ctas = format!(
            "CREATE TABLE test AS SELECT * FROM read_csv_auto('{path}')"
        );
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(&ctas).await },
        )
        .await
        .expect("ctas");
        let all = router
            .execute_rows("SELECT * FROM test")
            .await
            .expect("select all");
        eprintln!("PROBE-NN all={all:?}");
        let lower = router.execute_rows("SELECT a FROM test").await;
        eprintln!("PROBE-NN select-a={lower:?}");
        let upper = router.execute_rows("SELECT A FROM test").await;
        eprintln!("PROBE-NN select-A={upper:?}");
    }

    /// 探针 8（2026-09-15）：leading_zeros2——SELECT * 列序错乱（got 逆序）
    /// 与前导零数值化定性。
    #[tokio::test]
    async fn probe_leading_zeros_order() {
        let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/leading_zeros2.csv";
        if !std::path::Path::new(path).is_file() {
            eprintln!("PROBE-LZ SKIP");
            return;
        }
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        let ctas = format!("CREATE TABLE lz2 AS SELECT * FROM read_csv_auto('{path}')");
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(&ctas).await },
        )
        .await
        .expect("ctas");
        let all = router.execute_rows("SELECT * FROM lz2").await.expect("all");
        eprintln!("PROBE-LZ rows={all:?}");
        let proj = router
            .execute_rows("SELECT comune, codice_regione FROM lz2")
            .await
            .expect("proj");
        eprintln!("PROBE-LZ proj={proj:?}");
    }

    #[tokio::test]
    async fn probe_inf_string_cast() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        for sql in [
            "CREATE TABLE floats(f FLOAT)",
            "INSERT INTO floats VALUES ('INF'), (1), ('-INF')",
        ] {
            crate::auth::scope_principal(
                Some(crate::auth::Principal::super_admin("probe")),
                async { router.execute(sql).await },
            )
            .await
            .expect("setup");
        }
        // 存储层直读：'INF' 行须归一为 F64(inf)（serde_json 装不下非有限浮点，
        // 落库字符串由读侧按列类型归一——2026-09-13 五点修复的回归锁）
        let rows = db.storage().scan("floats").expect("scan");
        let inf_count = rows
            .iter()
            .filter(|r| matches!(r.get("f").map(|v| v.as_f64()), Some(Some(f)) if f == f64::INFINITY))
            .count();
        assert_eq!(inf_count, 1, "1 inf row expected as F64(inf), got {inf_count}");
        // DF 路径过滤（回归锁：'inf'::FLOAT 字面量下推 + F64(inf) 等值命中）
        let out = router
            .execute_rows("SELECT f FROM floats WHERE f = 'inf'::FLOAT")
            .await
            .expect("select");
        eprintln!("inf filter rows={}", out.len());
        assert_eq!(out.len(), 1, "expected 1 inf row, got {}", out.len());
    }

    /// 探针 3（2026-09-13）：nulls_small loop2 字典序排序复现——
    /// `SELECT NULL i ... UNION ALL SELECT range i FROM range(1000)` 后
    /// `ORDER BY i ASC NULLS LAST` 期望 0|1|2|3|4 实得 0|1|10|11|12（字典序）。
    /// 嫌疑：NULL 分支使 UNION 类型统一退化为 Utf8，数值列被字符串化。
    #[tokio::test]
    async fn probe_union_null_stringifies_range() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        let ctas_sql = "CREATE TABLE probe_t2 AS SELECT NULL i, i j FROM range(1000) tbl(i) UNION ALL SELECT range i, range j FROM range(1000)";
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(ctas_sql).await },
        )
        .await
        .expect("ctas");
        // 回归锁：UNION NULL ∪ Int64 的 CTAS 列类型必须是数值（I64）而非
        // 字符串化——此前 df.schema()（逻辑计划）报 Null 类型落 String 兜底，
        // 排序变字典序（0|1|10|11|12，nulls_small loop2 4 条 mismatch 根因）。
        if let Some(entity) = db.get_entity("probe_t2") {
            let i_ty = entity.fields.iter().find(|f| f.name == "i").unwrap();
            assert_eq!(
                format!("{:?}", i_ty.field_type),
                "I64",
                "UNION NULL∪Int64 column must coerce to I64, got {:?}",
                i_ty.field_type
            );
        }
        let out = router
            .execute_rows("SELECT i FROM probe_t2 ORDER BY i ASC NULLS LAST LIMIT 5")
            .await
            .expect("select");
        let rendered: Vec<String> = out
            .iter()
            .map(|v| {
                v.get("i")
                    .map(|x| x.to_string())
                    .unwrap_or_else(|| "<missing>".into())
            })
            .collect();
        // 期望数值序 0..4（NULL 排后被 LIMIT 截掉）
        assert_eq!(
            rendered, vec!["0", "1", "2", "3", "4"],
            "numeric order expected; lexicographic indicates Utf8 coercion"
        );
    }

    /// 端到端探针（2026-09-15 协议二进制化后新增语义锁）：
    /// CTAS 灌入走 data_arrow 直灌（2026-09-15 前是 NDJSON 中转）——验证
    /// Arrow IPC 编码的 List 列裸 NULL 槽位解码后是否正确存为 CompactValue::Null，
    /// 数组行是否保持 Value::Array 形态（不降级为字符串）。覆盖存储层 scan
    /// 和 SELECT 出口两条路径。
    #[tokio::test]
    async fn probe_ctas_null_list_end_to_end() {
        use crate::storage::pks_backend::CompactValue;
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
        let ctas_sql = "CREATE TABLE probe_tbl AS SELECT [i] l FROM range(1000) tbl(i) UNION ALL SELECT NULL l FROM range(3)";
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(ctas_sql).await },
        )
        .await
        .expect("ctas");
        // DSQP 直读（scan 原始形态）
        let storage = db.storage();
        let rows = storage.scan("probe_tbl").expect("scan");
        for (idx, row) in rows.iter().enumerate().take(6) {
            eprintln!("probe idx={idx} key={} l={:?}", row.key, row.get("l"));
        }
        let nulls = rows
            .iter()
            .filter(|r| matches!(r.get("l"), None | Some(CompactValue::Null)))
            .count();
        let arrays = rows
            .iter()
            .filter(|r| {
                matches!(r.get("l"), Some(CompactValue::Json(serde_json::Value::Array(_))))
            })
            .count();
        assert!(
            nulls >= 2,
            "2 bare-NULL rows expected as Null, got {nulls} null / {arrays} arrays (rows={})",
            rows.len()
        );
        // 出口层回归锁：DF 路径 SELECT l（mismatch 的真实路径——ORDER BY 走 DF）。
        // 第 35 轮挂账的"裸 NULL → [null]"缺陷已随 range 转写修复清偿（26/26 全绿），
        // 本断言锁死正确形态：3 行裸 null + 数值数组行，且数组行保持数组不降级字符串。
        let out = router
            .execute_rows("SELECT l FROM probe_tbl ORDER BY l NULLS FIRST")
            .await
            .expect("select");
        let null_count = out
            .iter()
            .filter(|v| matches!(v.get("l"), Some(serde_json::Value::Null) | None))
            .count();
        let array_count = out
            .iter()
            .filter(|v| matches!(v.get("l"), Some(serde_json::Value::Array(_))))
            .count();
        let stray_null_array = out
            .iter()
            .filter(|v| {
                matches!(
                    v.get("l"),
                    Some(serde_json::Value::Array(a)) if a.len() == 1 && a[0].is_null()
                )
            })
            .count();
        assert_eq!(null_count, 3, "3 bare-NULL rows expected as null");
        assert_eq!(array_count, 1000, "1000 [i] array rows expected");
        assert_eq!(
            stray_null_array, 0,
            "no [null] single-element arrays may appear (regression of round-35 defect)"
        );
    }

    #[tokio::test]
    async fn should_route_pk_hit_to_dsqp() {
        let db = setup().await;
        let router = PksSqlRouter::new(Arc::clone(&db));

        // 命中 PK 等值 → DSQP（即使表行数 > ROW_THRESHOLD）
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Select,
            filters: vec![("id".to_string(), json!(1))].into_iter().collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }

    /// 探针（2026-09-13，第 35 轮挂账的 list 裸 NULL → [null] 缺陷定位；
    /// 2026-09-15 起为历史语境——CTAS 灌入已改 data_arrow 直灌，不再走
    /// NDJSON 中转，本探针仅锁 arrow-json writer 库行为）：
    /// arrow-json writer 对 List 列 null 槽位输出字段缺失 `{}`（非 `"l":null`）。
    /// 若未来重新引入 JSON 中转路径，此行为约束读回侧缺列 → DSQP null 语义。
    #[tokio::test]
    async fn probe_ctas_ndjson_null_list_encoding() {
        use datafusion::arrow::array::{Int64Array, ListArray};
        use datafusion::arrow::buffer::{NullBuffer, OffsetBuffer};
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use datafusion::arrow::json::writer::WriterBuilder as JsonWriterBuilder;
        use datafusion::arrow::record_batch::RecordBatch;

        // 构造 l 列：[[0], [1], [null], null]——裸 NULL 行 + [NULL] 元素数组行
        let l = {
            use datafusion::arrow::array::{Int64Array, ListArray};
            use datafusion::arrow::buffer::{NullBuffer, OffsetBuffer};
            let values = Int64Array::from(vec![Some(0), Some(1), None]);
            let offsets = OffsetBuffer::new(vec![0i32, 1, 2, 3, 3].into());
            let field = datafusion::arrow::datatypes::Field::new(
                "item",
                datafusion::arrow::datatypes::DataType::Int64,
                true,
            );
            ListArray::new(
                Arc::new(field),
                offsets,
                Arc::new(values),
                Some(NullBuffer::from(vec![true, true, true, false])),
            )
        };
        let schema = Arc::new(Schema::new(vec![Field::new(
            "l",
            DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
            true,
        )]));
        let batch = RecordBatch::try_new(schema, vec![Arc::new(l)]).expect("batch");

        let mut buf = Vec::new();
        let mut writer = JsonWriterBuilder::new()
            .build::<_, datafusion::arrow::json::writer::LineDelimited>(&mut buf);
        writer.write_batches(&[&batch]).expect("write");
        let ndjson = String::from_utf8(buf).expect("utf8");
        let lines: Vec<&str> = ndjson.lines().collect();
        assert_eq!(lines.len(), 4, "4 rows expected: {ndjson}");
        // 行为锁（2026-09-13 定位结论）：arrow-json writer 对裸 NULL 槽位输出
        // 字段缺失 `{}`（不是 "l":null）——CTAS 落库侧缺列 → DSQP null 语义，
        // 正确性由端到端探针 probe_ctas_null_list_end_to_end 锁定；本探针只锁
        // writer 原始行为（[NULL] 元素数组行输出 "[null]" 数组、裸 NULL 行无键）。
        assert!(
            lines.iter().any(|l| l.trim() == "{}"),
            "bare NULL row serializes as field-missing {{}}: {ndjson}"
        );
        assert!(
            lines.iter().any(|l| l.contains("[null]")),
            "[NULL] element row should serialize as [null], got: {ndjson}"
        );
    }

    #[tokio::test]
    async fn should_route_indexed_hit_to_dsqp() {
        let db = setup().await;
        let router = PksSqlRouter::new(Arc::clone(&db));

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
        let router = PksSqlRouter::new(Arc::clone(&db));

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
        let router = PksSqlRouter::new(Arc::clone(&db));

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

        let router = PksSqlRouter::new(Arc::clone(&db));

        // 注册**已本地化**外部表（MemTable 有 2 行，但本地 PKS 表只有 1 行）
        router
            .ctx
            .register_mem_external_table("ext_data", make_mem_table(), true)
            .expect("register_mem");

        // 查询已本地化外部表 → 应走 DSQP 路径（查 PKS 本地数据）。
        // 裸列投影：`*` 通配自 2026-09-15 契约变更（proj_has_nonsimple_expr）起
        // 判复杂交 DataFusion——本测试验证 localized 路由决策，非投影形态。
        let result = router
            .execute("SELECT id, val FROM ext_data WHERE id = 1")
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

        let router = PksSqlRouter::new(Arc::clone(&db));

        // 查询纯本地表 → DSQP（简单查询 + PK 等值）。
        // 裸列投影：`*` 通配自 2026-09-15 契约变更起判复杂交 DataFusion。
        let result = router
            .execute("SELECT id FROM local_tbl WHERE id = 42")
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
        let router = PksSqlRouter::new(Arc::clone(&db));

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

    // 注：原 extract_sql_pattern_folds_string_literals 测试已随 495d077b〔sha 验伪 2026-09-18〕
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

/// Plan52：ALTER TABLE 执行能力测试（RENAME TABLE / RENAME COLUMN / ADD COLUMN）。
/// 照 foreign_table_routing_tests 的直写模式（权限门不在回归范围）。
#[cfg(test)]
mod alter_table_tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    /// 建表 + 直写 1 行 (a=11, b=1)
    async fn setup_with_row(router: &PksSqlRouter, db: &Arc<PksDb>, table: &str) {
        router
            .execute(&format!("CREATE TABLE {table} (a INTEGER, b INTEGER)"))
            .await
            .expect("create");
        let mut v = HashMap::new();
        v.insert("a".to_string(), json!(11));
        v.insert("b".to_string(), json!(1));
        db.storage().insert(table, 11, v).expect("insert");
    }

    #[tokio::test]
    async fn alter_rename_table_basic() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_alt_a").await;

        // 先扫一次让 provider 落 catalog（stale 复现前提，同 drop_recreate 测试）
        router.execute("SELECT * FROM t_alt_a").await.expect("scan old");

        router
            .execute("ALTER TABLE t_alt_a RENAME TO t_alt_b")
            .await
            .expect("rename");

        // 新名可查且数据完整
        let result = router.execute("SELECT * FROM t_alt_b").await.expect("scan new");
        let rows = match &result {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                b.iter().map(|x| x.num_rows()).sum::<usize>()
            }
            RouteResult::Dsqp(resp) => resp.data.len(),
        };
        assert_eq!(rows, 1, "rename 后数据必须完整（1 行）");

        // 旧名不可查
        let old = router.execute("SELECT * FROM t_alt_a").await;
        assert!(old.is_err(), "旧表名 rename 后必须不可查");
    }

    #[tokio::test]
    async fn alter_rename_table_mysql_syntax() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_my_a").await;

        router
            .execute("RENAME TABLE t_my_a TO t_my_b")
            .await
            .expect("mysql rename");

        assert!(router.execute("SELECT * FROM t_my_b").await.is_ok());
        assert!(router.execute("SELECT * FROM t_my_a").await.is_err());
    }

    #[tokio::test]
    async fn alter_rename_table_missing_fails() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        let r = router.execute("ALTER TABLE ghost TO nowhere").await;
        assert!(r.is_err(), "rename 不存在的表必须报错");
    }

    #[tokio::test]
    async fn alter_rename_column() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_rc").await;

        router
            .execute("ALTER TABLE t_rc RENAME COLUMN a TO a2")
            .await
            .expect("rename column");

        // 新列名可查（WHERE 走新名），数据完整
        let result = router
            .execute("SELECT a2 FROM t_rc WHERE a2 = 11")
            .await
            .expect("scan new col");
        let rows = match &result {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                b.iter().map(|x| x.num_rows()).sum::<usize>()
            }
            RouteResult::Dsqp(resp) => resp.data.len(),
        };
        assert_eq!(rows, 1, "rename column 后数据必须保留");
    }

    #[tokio::test]
    async fn alter_rename_column_system_rejected() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_syscol").await;

        let r = router
            .execute("ALTER TABLE t_syscol RENAME COLUMN _pks_uid TO evil")
            .await;
        assert!(r.is_err(), "系统列 rename 必须被拒绝");
    }

    #[tokio::test]
    async fn alter_add_column_old_rows_null() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_addcol").await;

        router
            .execute("ALTER TABLE t_addcol ADD COLUMN c INTEGER")
            .await
            .expect("add column");

        // 旧行新列 = Null；查询不炸
        let result = router
            .execute("SELECT a, c FROM t_addcol")
            .await
            .expect("scan after add");
        match &result {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                assert!(!b.is_empty(), "应有结果 batch");
                assert_eq!(b[0].num_rows(), 1, "旧行保留");
            }
            RouteResult::Dsqp(resp) => {
                assert_eq!(resp.data.len(), 1, "旧行保留");
            }
        }
    }

    #[tokio::test]
    async fn alter_add_column_duplicate_rejected() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_dup").await;

        let r = router
            .execute("ALTER TABLE t_dup ADD COLUMN a INTEGER")
            .await;
        assert!(r.is_err(), "重复列名必须被拒绝");
    }

    #[tokio::test]
    async fn alter_drop_column_not_yet() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        setup_with_row(&router, &db, "t_dropcol").await;

        let r = router
            .execute("ALTER TABLE t_dropcol DROP COLUMN b")
            .await;
        assert!(r.is_err(), "DROP COLUMN 本期应明确报错（Plan53）");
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

#[cfg(test)]
mod ctas_ndjson_null_tests {
    //! 真_bug #8 探针（2026-09-15 起为历史语境——CTAS 灌入已改 data_arrow
    //! 直灌，不再走 NDJSON 中转；本组仅锁 arrow-json writer 库对 null List
    //! 槽位的编码行为，供未来 JSON 路径回归时参照）。
    //! DuckDB 语料形态：`SELECT [i] l FROM range(1000) UNION ALL SELECT NULL`
    //! —— l 列 List(Int64)，末 3 行是裸 NULL（整个 list 为 null）。
    //! arrow-json writer 输出字段缺失 `{}`（非 `"l":null`）；data_arrow 路径
    //! 的裸 NULL 槽位由 decode 侧 is_null → 显式 null（语义一致，形态不同）。

    #[test]
    fn arrow_json_null_list_slot_encoding() {
        use datafusion::arrow::array::ArrayRef;
        use std::sync::Arc;

        // 构造 ListArray：[[0], [1], null, [3]]（第 3 槽位整体为 null）。
        // 走 ListBuilder：append_value([x]) = 非 null 槽位，append_null() =
        // 整个 list 为 null（validity bitmap=0），语义与 DuckDB
        // `SELECT [i] UNION ALL SELECT NULL` 的裸 NULL 一致。
        use datafusion::arrow::array::ListBuilder;
        let values_builder = datafusion::arrow::array::Int64Builder::new();
        let mut lb = ListBuilder::new(values_builder);
        lb.values().append_value(0);
        lb.append(true); // [0]
        lb.values().append_value(1);
        lb.append(true); // [1]
        lb.append(false); // null（整个 list 为 null）
        lb.values().append_value(3);
        lb.append(true); // [3]
        let list = lb.finish();
        let col: ArrayRef = Arc::new(list);
        let batch = datafusion::arrow::record_batch::RecordBatch::try_from_iter(vec![(
            "l",
            col,
        )])
        .unwrap();

        // 与 router CTAS 同款 writer
        use datafusion::arrow::json::writer::WriterBuilder as JsonWriterBuilder;
        let mut buf = Vec::new();
        let mut writer = JsonWriterBuilder::new()
            .build::<_, datafusion::arrow::json::writer::LineDelimited>(&mut buf);
        writer.write_batches(&[&batch]).unwrap();
        let ndjson = String::from_utf8(buf).unwrap();
        eprintln!("[CTAS探针] NDJSON 输出:\n{ndjson}");

        // 探针记录的真实现状（2026-09-13）：arrow-json writer 对 null List 槽位
        // 输出 {} —— 字段直接缺失（既不是 null 也不是 [null]）。这使 CTAS 的
        // BulkInsert 行缺失 l 字段，存储层兜底决定落库形态（[null] 包层的
        // 来源在缺字段兜底，不在 NDJSON 编码本身）。
        let lines: Vec<&str> = ndjson.lines().collect();
        assert_eq!(lines.len(), 4, "应有 4 行");
        assert_eq!(lines[0], "{\"l\":[0]}");
        assert_eq!(lines[1], "{\"l\":[1]}");
        assert_eq!(lines[2], "{}", "null List 槽位输出空对象（字段缺失）——真_bug #8 根因");
        assert_eq!(lines[3], "{\"l\":[3]}");
    }

    /// 2026-09-26 回归锚（MTR 语料三分法 SET 挂账收编，两台账 30 处）：
    /// MySQL 系 SET 会话语句此前直落 DataFusion 报 "SetTransaction not
    /// implemented" / "could not find config namespace"——现按 no-op 接受。
    /// 不在白名单的未知变量保持原 DF 报错路径（不吞未知面）。
    /// （本模块 use 面窄，依赖局部引入）
    #[tokio::test]
    async fn set_session_statements_noop_accepted() {
        use crate::PksSqlRouter;
        use crate::auth::{Principal, scope_principal};
        use crate::engine::PksDb;
        use std::sync::Arc;
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));

        for sql in [
            "SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
            "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "SET TRANSACTION READ ONLY",
            "SET transaction_read_only = 0",
            "SET SESSION autocommit = 1",
            "SET sql_mode = 'STRICT_TRANS_TABLES'",
        ] {
            scope_principal(Some(Principal::super_admin("set-repro")), async {
                let r = router.execute(sql).await;
                assert!(r.is_ok(), "SET no-op 面应接受: {sql} -> {:?}", r.err());
            })
            .await;
        }

        // 未知变量：保持既有 DataFusion 报错（收编面不越权）
        scope_principal(Some(Principal::super_admin("set-repro")), async {
            let r = router.execute("SET definitely_not_a_real_var = 1").await;
            assert!(r.is_err(), "未知变量不吞——保持 DF 原报错路径");
        })
        .await;
    }
}
