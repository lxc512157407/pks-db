//! 路由器 API 面（自 router.rs 1:1 下沉）：构造/缓存配置/执行入口/外部表本地化。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
use thiserror::Error;
use super::super::router_utils::{
    extract_where_clause, write_invalidation_for_stmt,
};
use super::mask_conn_str;
use super::{ForeignLocalizationInfo, PksSqlRouter, RouteResult, RouterError, ROW_THRESHOLD};

impl PksSqlRouter {
    pub fn new(db: Arc<PksDb>) -> Self {
        let ctx = Arc::new(PksSessionContext::new(&db));
        Self {
            db,
            ctx,
            cache: DataFusionCache::new(),
            column_security: None,
            active_txn_id: parking_lot::Mutex::new(None),
            prepared_statements: parking_lot::Mutex::new(Default::default()),
            listen_channels: parking_lot::Mutex::new(Default::default()),
            execute_depth: std::sync::atomic::AtomicUsize::new(0),
            pending_notifications: parking_lot::Mutex::new(Vec::new()),
            rbac_enforced: false,
            trigger_depth: parking_lot::Mutex::new(0),
            triggers_reregistered: std::sync::atomic::AtomicBool::new(false),
            session_id: super::next_session_id(),
            temp_tables: parking_lot::Mutex::new(Default::default()),
        }
    }

    /// #7 端到端鉴权联动：构造默认开启 RBAC 强制校验的 router（测试/显式模式用），
    /// 使 `route()` 在执行前按当前 `Principal` 对照 `RoleRegistry` 做权限门。
    pub fn new_enforcing(db: Arc<PksDb>) -> Self {
        let mut r = Self::new(db);
        r.rbac_enforced = true;
        r
    }

    /// #7 生产入口构造：身份感知 router——**当前 task 存在已验证 Principal 时**
    /// 开启 RBAC 强制，否则保持宽松语义。
    ///
    /// 语义：HTTP `/sql` 入口已在 `principal_context::scope` 内执行（身份必经
    /// task-local 注入），此处读到 `Some` 即 enforcing——GRANT 后放行、REVOKE 后
    /// 拒绝、匿名（scope 无身份）在 `enforce_rbac` fail-closed 拒绝。嵌入式宿主/
    /// 集成测试直调 handler 无 scope，读到 `None` → 与 `new()` 宽松语义一致，
    /// 既有直调面零影响。生产与嵌入式的分界线是「是否有身份上下文」，而非调用
    /// 方编译开关。
    pub fn new_identity_aware(db: Arc<PksDb>) -> Self {
        let mut r = Self::new(db);
        r.rbac_enforced = crate::auth::current_principal().is_some();
        r
    }

    /// #7 builder 版：显式开启 RBAC 强制（`with_context`/`with_active_txn` 等
    /// 事务路径构造后按身份补开，与 `new_identity_aware` 同判据由调用方掌握）。
    pub fn with_rbac_enforced(mut self) -> Self {
        self.rbac_enforced = true;
        self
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
            column_security: None,
            active_txn_id: parking_lot::Mutex::new(None),
            prepared_statements: parking_lot::Mutex::new(Default::default()),
            listen_channels: parking_lot::Mutex::new(Default::default()),
            execute_depth: std::sync::atomic::AtomicUsize::new(0),
            pending_notifications: parking_lot::Mutex::new(Vec::new()),
            rbac_enforced: false,
            trigger_depth: parking_lot::Mutex::new(0),
            triggers_reregistered: std::sync::atomic::AtomicBool::new(false),
            session_id: super::next_session_id(),
            temp_tables: parking_lot::Mutex::new(Default::default()),
        }
    }

    /// 跨请求 SQL 事务路径（B-8 配套）：在 `with_context` 基础上显式绑定本 router
    /// 实例所属的活跃事务 id。后续 DML/SAVEPOINT 语句据此把写缓冲挂到对应事务
    /// 工作集（executor 侧 `txn_workspace` 以 txn_id 为键）。
    ///
    /// 调用方（HTTP handler）应在每次请求按 `transaction_id` 从
    /// `TxnSessionRegistry` 取回 context 与 txn_id，分别传入 `with_context` /
    /// 本方法，使同一事务的多条 SQL 落到同一工作集。
    pub fn with_active_txn(
        db: Arc<PksDb>,
        ctx: Arc<PksSessionContext>,
        txn_id: impl Into<String>,
    ) -> Self {
        Self {
            db,
            ctx,
            cache: DataFusionCache::new(),
            column_security: None,
            active_txn_id: parking_lot::Mutex::new(Some(txn_id.into())),
            prepared_statements: parking_lot::Mutex::new(Default::default()),
            listen_channels: parking_lot::Mutex::new(Default::default()),
            execute_depth: std::sync::atomic::AtomicUsize::new(0),
            pending_notifications: parking_lot::Mutex::new(Vec::new()),
            rbac_enforced: false,
            trigger_depth: parking_lot::Mutex::new(0),
            triggers_reregistered: std::sync::atomic::AtomicBool::new(false),
            session_id: super::next_session_id(),
            temp_tables: parking_lot::Mutex::new(Default::default()),
        }
    }

    /// 挂账③（plan64 附加批）：drain 本会话所有 LISTEN 通道的待投递通知
    /// （pgwire do_query 在每条语句响应后 piggyback A 帧用）。返回
    /// (channel, payload) 列表；无监听/无事件 → 空。
    pub fn drain_pending_notifications(&self) -> Vec<(String, String)> {
        let channels: Vec<(String, u64)> =
            self.listen_channels.lock().iter().map(|(k, v)| (k.clone(), *v)).collect();
        let mut out = Vec::new();
        for (channel, sub_id) in channels {
            for ev in self.db.executor.observers.drain_push_events(sub_id) {
                let payload = ev
                    .data
                    .get("payload")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                out.push((channel.clone(), payload));
            }
        }
        out
    }

    /// 挂账③：本会话是否有活跃 LISTEN（pgwire 空闲心跳轮询可用）。
    pub fn has_listen_channels(&self) -> bool {
        !self.listen_channels.lock().is_empty()
    }

    /// 自定义执行缓存参数（TTL 秒 / 最大条目数）。
    pub fn with_cache_config(mut self, ttl_secs: u64, max_entries: u64) -> Self {
        self.cache = DataFusionCache::with_config(ttl_secs, max_entries);
        self
    }

    /// P0-X2：注入列安全执行器——CTAS 物化前按【源列】裁定、按【输出列】丢弃，
    /// 堵住 `CREATE TABLE t AS SELECT salary AS x FROM employees` 把受保护列
    /// 以别名物化进无策略新表的绕过。优先于进程级 `global_column_security()`
    /// （后者由 executor 装配点写入，见 `pks-auth::column_security` 模块注释）。
    pub fn with_column_security(
        mut self,
        sec: crate::auth::column_security::ColumnSecurity,
    ) -> Self {
        self.column_security = Some(sec);
        self
    }

    /// 访问执行缓存（用于失效/观测，如 Phase 3 的 DELETE 事件失效）。
    pub fn cache(&self) -> &DataFusionCache {
        &self.cache
    }

    /// G-17 pgwire v2：读取当前活跃事务 id。
    ///
    /// pgwire 连接层把事务命令（BEGIN/COMMIT/…）委托给 per-connection router
    /// 执行（`route()` 的 B-8 事务分支自管 `active_txn_id`），DML 侧执行前据此
    /// 判定"是否在事务内"并注入 `via.transaction_id`。只读视图，清空仍由
    /// `route()` 的 COMMIT/ROLLBACK 分支负责。
    pub fn active_txn(&self) -> Option<String> {
        self.active_txn_id.lock().clone()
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
                    super::super::router_projection::project_rows_by_projection(sql, &resp.data)
                {
                    return Ok(rows
                        .into_iter()
                        .map(serde_json::Value::Object)
                        .collect());
                }
                let data = super::super::router_projection::reorder_rows_by_projection(sql, &resp.data)
                    .unwrap_or(resp.data);
                Ok(data
                    .into_iter()
                    .map(|m| serde_json::Value::Object(m.into_iter().collect()))
                    .collect())
            }
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => Ok(
                crate::datafusion::arrow_conv::record_batches_to_rows(&batches),
            ),
            // G-09 多结果集：`CALL` 的过程体返回多个结果集时，按序拼接成一个行序列
            // （HTTP JSON / 脚本消费面没有"多结果集"容器，拼接是这里唯一无损顺序的
            // 表示；需要逐结果集边界的调用方请用下面的 `execute_multi`）。
            RouteResult::Multi(sets) => {
                let mut out = Vec::new();
                for s in sets {
                    out.extend(self.rows_of_result(s)?);
                }
                Ok(out)
            }
        }
    }

    /// 逐结果集执行（G-09 多结果集）：与 `execute_rows` 同语义，但**保留结果集
    /// 边界**——`CALL` 返回 N 个结果集时返回 N 段行向量。需要区分各结果集
    /// （MySQL 客户端多结果集协议、逐集 schema 校验）的消费方用本接口。
    pub async fn execute_multi(&self, sql: &str) -> Result<Vec<Vec<serde_json::Value>>, RouterError> {
        match self.execute(sql).await? {
            RouteResult::Multi(sets) => {
                let mut out = Vec::with_capacity(sets.len());
                for s in sets {
                    out.push(self.rows_of_result(s)?);
                }
                Ok(out)
            }
            other => Ok(vec![self.rows_of_result(other)?]),
        }
    }

    /// 单个 `RouteResult` → JSON 行（与 `execute_rows` 各分支同口径，抽出来供
    /// 多结果集路径复用，避免两处口径漂移）。
    fn rows_of_result(&self, r: RouteResult) -> Result<Vec<serde_json::Value>, RouterError> {
        match r {
            RouteResult::Dsqp(resp) => {
                let data = super::super::router_projection::reorder_rows_by_projection("", &resp.data)
                    .unwrap_or(resp.data);
                Ok(data
                    .into_iter()
                    .map(|m| serde_json::Value::Object(m.into_iter().collect()))
                    .collect())
            }
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => Ok(
                crate::datafusion::arrow_conv::record_batches_to_rows(&batches),
            ),
            RouteResult::Multi(sets) => {
                let mut out = Vec::new();
                for s in sets {
                    out.extend(self.rows_of_result(s)?);
                }
                Ok(out)
            }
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
    pub(crate) fn spawn_background_localization(&self, tables: &[String], sql: &str) {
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
        use super::super::router_utils::InvalidationScope;

        // 挂账②（plan64 附加批）：咨询锁归属按语句执行主体注入——UDF 无
        // 状态，经 thread_local（math_functions::set_lock_owner）语句级传递
        // 当前 principal 名。无身份上下文（内嵌/测试）回退 "process"。
        {
            let owner = crate::auth::current_principal().map(|p| p.id);
            crate::sql_compat::math_functions::set_lock_owner(owner);
        }

        // REFRESH MATERIALIZED VIEW 前置拦截（2026-10-03 OLAP 追评 ③）：
        // sqlparser 0.62 无该 Statement 变体（parse 失败落 DF 兜底同样失败），
        // 文本形态前置识别：drop 物化表 → 重放持久化定义重建。marker = views
        // 的 MATERIALIZED: 前缀（route.rs CREATE MATERIALIZED VIEW 分支写入）。
        {
            let t = sql.trim_start();
            let up = t.to_ascii_uppercase();
            if up.starts_with("REFRESH MATERIALIZED VIEW ") {
                let name = t["REFRESH MATERIALIZED VIEW ".len()..].trim().trim_end_matches(';').trim();
                if name.is_empty() {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "REFRESH MATERIALIZED VIEW requires a view name".into(),
                    )));
                }
                let def = self.db.views.get(name).map(|d| d.clone()).filter(|d| d.starts_with("MATERIALIZED:"));
                let Some(def) = def else {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("materialized view '{name}' not found"),
                    )));
                };
                let create_sql = def.strip_prefix("MATERIALIZED:").unwrap_or(&def);
                // 重建：drop 表 → 原定义重放（CREATE 路径自带重名拒绝，故先 drop）
                let _ = self.db.drop_table(name);
                let _ = self.db.drop_view(name);
                let _ = self.ctx.session_context().deregister_table(name.to_string());
                // 重放需带 AST：stmt=None 会落 DF 兜底，而 DF 55 不支持
                // MATERIALIZED VIEW 语法（"Materialized views not supported"）。
                // parse_sql 拿 AST 后走 route → 命中 CREATE MV 分支（改写 CTAS 物化）。
                let stmts = crate::sql_compat::parser::parse_sql(create_sql)
                    .map_err(|e| RouterError::Dsqp(crate::error::PksError::ValidationError(e)))?;
                let stmt = stmts.first();
                Box::pin(self.route(create_sql, stmt)).await?;
                // 重建后失效 MV 表缓存：否则 TTL 内同文 SELECT 命中旧物化结果
                // （重建 = 表内容全变，等价一次全表重写）。
                self.cache.invalidate_table(name);
                return Ok(RouteResult::DataFusion(vec![]));
            }
        }

        // 0. 执行缓存命中（复杂查询重复）→ 直接返回，不解析
        if let Some(cached) = self.cache.get_execution(sql) {
            return Ok(RouteResult::DataFusionCacheHit((*cached).clone()));
        }

        // G-15：本会话已登记临时表时**不走 AST 缓存快路径**。缓存里存的是
        // 未经临时表名称解析的原始 AST（键 = 原始 SQL 全文），命中即意味着
        // `SELECT * FROM tmp` 拿到的仍是逻辑名 AST——解析到持久表或无表，
        // 临时表形同不存在。临时表是低频用法，这里宁可每次重解析。
        let temp_active = self.has_temp_tables();

        // G-12：schema 限定名（`s.t`）启发式预检。缓存快路径里存的是**未经
        // 限定名解析**的原始 AST——命中即 `SELECT * FROM s.t` 仍按裸表 `t` 走，
        // 限定名形同虚设（与临时表同款陷阱）。判定为保守启发式：宁可误报
        // （只是少走一次缓存快路径、多解析一次），不可漏报（静默语义错误）。
        // 漏改写只发生在 2 段 ObjectName 上，`1.5` / 字符串里的点都不会被改写。
        let maybe_qualified = super::schemas::looks_qualified(sql);

        // AST 缓存：键 = 原始 SQL 全文。🔴 原"模式键"（字面量折叠成 ?）把同形
        // 不同值的 SQL 复用成同一棵含旧字面量的 AST——`INSERT VALUES (2,…)`
        // 会执行成缓存的 `(1,…)`（Duplicate PK），`WHERE id=2` 会静默查出
        // `id=1` 的结果（sqllogictest 骨架接入时实锤）。同一文本 ↔ 同一 AST
        // 是健全键；字面量不同 → 键不同 → 重新解析（解析开销本就远小于执行）。
        // G-15：有临时表时跳过本快路径（理由见上方 `temp_active` 注释）。
        // G-12：含限定名时同样跳过（理由见上方 `maybe_qualified` 注释）。
        if !temp_active && !maybe_qualified {
            if let Some(cached_ast) = self.cache.get_ast_pattern(sql) {
                tracing::debug!(sql, "SQL AST 缓存命中，复用解析结果");
                // 使用缓存的AST，跳过解析步骤
                let stmt = Some(&*cached_ast); // Arc<Statement> -> &Statement
                // 继续原有流程（失败路径先失效再传错，BATCH-45，见下方第 3 步注释）
                let write_scope = stmt
                    .and_then(write_invalidation_for_stmt)
                    .or_else(|| super::super::router_utils::copy_scope_from_text(sql));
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
        }

        // BATCH-114：MySQL `LIMIT o, c` 逗号分页在 parse 前归一为
        // `LIMIT c OFFSET o`——Generic/PG 方言静默丢 limit 子句 → 全表返回
        //（🔴 静默多数据）。router 是所有 SQL 入口（PksSessionContext.sql 的
        // 改写链只覆盖 DF 兜底路径，DSQP 直译/缓存键同样吃这里的归一）。
        let sql_owned;
        let sql = if sql.to_ascii_uppercase().contains("LIMIT") {
            sql_owned = crate::sql_compat::parser::rewrite_mysql_limit_comma(sql);
            sql_owned.as_str()
        } else {
            sql
        };

        // 1. 解析一次
        let parsed = crate::sql_compat::parser::parse_sql(sql).ok();

        // G-15：会话级临时表名称解析——把语句里引用到的临时表**逻辑名**改写为
        // 会话私有物理名，并同步重生成 SQL 文本。二者必须同源：DSQP 直译路径
        // 消费 AST、DataFusion 兜底路径消费 SQL 文本，只改其一 = 同一条语句在
        // 两条路径上打到不同的表（静默语义错误）。无临时表时整段短路（零开销）。
        // G-12：schema 限定名解析（`s.t` → `s__t`）。先于临时表解析——限定名
        // 展平后才是单段物理名；无限定名时整段短路。
        let (eff_sql, parsed) = if maybe_qualified {
            let (s, v) = self.resolve_schema_names(sql, parsed.unwrap_or_default());
            (s, Some(v))
        } else {
            (sql.to_string(), parsed)
        };
        let (eff_sql, parsed) = if temp_active {
            let (s, v) = self.resolve_temp_names(&eff_sql, parsed.unwrap_or_default());
            (s, Some(v))
        } else {
            (eff_sql, parsed)
        };
        // 后续一律用改写后的文本（无改写时与原文逐字节相同）。
        let sql: &str = &eff_sql;
        // 多语句（';' 分隔）：逐条递归执行，仅返回末条结果（SQL 客户端惯例）。
        // 每条子语句走完整缓存/失效逻辑；解析失败的单条由 route 正常报错。
        let n = parsed.as_ref().map(|s| s.len()).unwrap_or(0);
        if n > 1 {
            // 多语句（';' 分隔）：逐条执行，仅返回末条结果（SQL 客户端惯例）。
            // 每条子语句直接走 route（含写/DDL 失效），不复用 execute 递归——
            // async fn 直接递归须 Box::pin（未来大小无限），且子语句恒为单条、
            // 无需再判多语句，直接 route 更明确。
            let mut last = RouteResult::DataFusion(vec![]);
            for sub in parsed.iter().flatten() {
                let sub_sql = sub.to_string();
                let sub_stmt = Some(sub);
                let write_scope = sub_stmt
                    .and_then(write_invalidation_for_stmt)
                    .or_else(|| super::super::router_utils::copy_scope_from_text(&sub_sql));
                let r = match self.route(&sub_sql, sub_stmt).await {
                    Ok(r) => r,
                    Err(e) => {
                        self.apply_invalidation(write_scope);
                        return Err(e);
                    }
                };
                self.apply_invalidation(write_scope);
                last = r;
            }
            return Ok(last);
        }
        let stmt = parsed
            .as_ref()
            .and_then(|s| if s.len() == 1 { Some(&s[0]) } else { None });

        // 缓存解析结果（键 = SQL 全文，见上方注释）。G-15：临时表会话里存的是
        // **改写后**的 AST，其键（改写后文本）与原始文本不同，不会被快路径误命中。
        if !temp_active {
            if let Some(stmt) = stmt {
                self.cache.put_ast_pattern(sql.to_string(), Arc::new(stmt.clone()));
            }
        }

        // 2. route_with_invalidation 内部从同一 AST 预计算写/DDL 失效范围
        //    （AST 解析失败的方言 COPY——如 DuckDB `DELIMITER '\t'` sqlparser
        //    拒解析——用文本形态兜底，router_utils::copy_scope_from_text：SQL
        //    文本键缓存感知不到 COPY 改写的外部文件，write_header_default
        //    line 36 实锤）
        //
        // 3-4. 路由执行 + 失效（BATCH-45 失败也失效）
        self.route_with_invalidation(sql, stmt).await
    }

    /// route + 写/DDL 失效的执行尾段（v7：execute 与 execute_stmt 共用）
    /// ——BATCH-45 语义（失败也失效）+ B8 事务注入均在 route 内完成。
    pub(crate) async fn route_with_invalidation(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        let write_scope = stmt
            .and_then(write_invalidation_for_stmt)
            .or_else(|| super::super::router_utils::copy_scope_from_text(sql));
        let result = match self.route(sql, stmt).await {
            Ok(r) => r,
            Err(e) => {
                self.apply_invalidation(write_scope);
                return Err(e);
            }
        };
        // 写/DDL 成功 → 失效（无重复解析）
        self.apply_invalidation(write_scope);
        Ok(result)
    }

    /// v7 AST 直执行入口（wire_compare 2026-10-08）：pgwire 参数化路径 Bind
    /// 阶段已把 `$N` 回填为字面量 AST，本入口跳过 execute 的文本缓存键判定
    /// 与重解析直接进 route——同模式不同参数的 N 次 Bind 只付一次 Parse
    /// （Parse 阶段完成，骨架存 `PksPrepared`）。
    ///
    /// 与 execute 的刻意差异：不查/不写 AST 模式缓存——回填后 AST 含具体
    /// 参数，全文键下写缓存只产生 miss 垃圾；真复用在 pgwire 侧骨架 AST。
    /// 失效语义与 execute 一致（route_with_invalidation）。
    pub async fn execute_stmt(
        &self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<RouteResult, RouterError> {
        let sql = stmt.to_string();
        self.route_with_invalidation(&sql, Some(stmt)).await
    }
}
