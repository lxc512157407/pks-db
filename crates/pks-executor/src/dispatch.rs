/// 请求分发模块 - 核心路由逻辑
///
/// 职责：
/// 1. 前置处理：幂等检查、缓存查询、表校验、确认
/// 2. 智能路由分发到各操作处理器
/// 3. 后置处理委托至 dispatch_post.rs
///
/// 安全守卫（沙箱 + 国密）见 `dispatch_guard.rs`
/// 校验子模块见 `dispatch_validate.rs`（dry_run / explain）
/// 后置处理见 `dispatch_post.rs`（缓存更新、审计日志、事件推送）
use super::DsqpExecutor;
use crate::cache;
use crate::error::PksResult;
use crate::protocol::idempotency_cache::IdempotencySentinelGuard;
use crate::protocol::{
    DsqpOperation, DsqpRequest, DsqpResponse, validate_request,
};
#[cfg(feature = "approx-query")]
use crate::storage::approx_query_cache;

// 🔴-17.6/18.116 修复：将 DsqpOperation 映射到 WalOpType，
// 使 HookRegistry::run_before_gate 能在 dispatch 路径正确求值。
fn dsqp_to_wal_op(op: &DsqpOperation) -> crate::storage::wal::WalOpType {
    use crate::storage::wal::WalOpType;
    match op {
        DsqpOperation::Insert
        | DsqpOperation::Upsert
        | DsqpOperation::BulkInsert
        | DsqpOperation::BulkUpsert => WalOpType::Insert,
        DsqpOperation::Update => WalOpType::Update,
        DsqpOperation::Delete => WalOpType::Delete,
        DsqpOperation::ColumnarCreate => WalOpType::CreateTable,
        DsqpOperation::DropTable | DsqpOperation::DropView => WalOpType::DropTable,
        DsqpOperation::CreateView => WalOpType::CreateTable,
        _ => WalOpType::Insert,
    }
}

/// 判断是否为写操作（需经过 AuthzHook.before_gate 闸门的操作）。
///
/// 读操作（Select/VectorSearch/...）由 `self.authorize(req)` 统一鉴权，
/// 不经过 HookRegistry before_gate（与 distributed leader_dml 路径一致——
/// 该路径只走写操作）。
///
/// P0 修复（扫描 #4）：补全原先漏掉的破坏性/持久化写操作——
/// Backup/Restore（备份恢复整库写）、VectorCompact/DedupVector（重写向量存储）、
/// SpatialBuildIndex/SpatialPersist（写索引文件）。角色管理操作（CreateRole/
/// GrantPermission 等）是 WalOpType 层专用 op，不经 DSQP dispatch，闸门在
/// distributed 侧由 on_batch_flushed 前置检查承担。
fn is_write_op(op: &DsqpOperation) -> bool {
    matches!(
        op,
        DsqpOperation::Insert
            | DsqpOperation::Upsert
            | DsqpOperation::BulkInsert
            | DsqpOperation::BulkUpsert
            | DsqpOperation::Update
            | DsqpOperation::Delete
            | DsqpOperation::ColumnarCreate
            | DsqpOperation::ColumnarInsert
            | DsqpOperation::DropTable
            | DsqpOperation::DropView
            | DsqpOperation::CreateView
            | DsqpOperation::Backup
            | DsqpOperation::Restore
            | DsqpOperation::VectorCompact
            | DsqpOperation::DedupVector
            | DsqpOperation::SpatialBuildIndex
            | DsqpOperation::SpatialPersist
    )
}

impl DsqpExecutor {
    /// 核心执行函数 - 请求预处理 → 路由分发 → 后置处理
    ///
    /// Plan 10 M2：在执行链外层埋点，统一记录 query_count / error_count / latency。
    /// 实际逻辑委托至 execute_dispatch，保证 Err 路径也被统计。
    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // metrics 自身查询不计入，避免观测自身导致计数膨胀
        let is_metrics_op = req.operation == DsqpOperation::Metrics;
        let started = std::time::Instant::now();

        let result = self.execute_dispatch(req);

        // 幂等错误分类缓存：确定性错误（校验/权限/表不存在等）缓存错误响应，
        // 同 key 重试直接返回同样错误、免重执行；瞬态错误（IO/容量/事务）不缓存，
        // sentinel 由 execute_dispatch 内 RAII guard 清除，重试重新执行。
        // （原实现错误一律不进缓存——08-04 注释"失败也缓存防重试风暴"从未在
        // 生产链路生效，本处落地为分类语义，兼得防风暴与可重试。）
        if let (Err(e), Some(key)) = (&result, req.idempotency_key.as_deref())
            && !e.is_transient()
        {
            let error_resp = crate::protocol::DsqpResponse {
                status: "error".into(),
                operation: req.operation.to_string(),
                table: req.table.clone(),
                error: Some(e.to_string()),
                // code() 是稳定字符串码（PKS-*-NNNN）。DsqpErrorCode 枚举无
                // PksError 全量映射，用 Unknown(String) 保留原始码（PR6 语义：
                // 不静默降级，调用方可据原始码分支）。
                error_code: Some(crate::protocol::DsqpErrorCode::Unknown(e.code().to_string())),
                ..Default::default()
            };
            self.idempotency_cache().finalize(key, &error_resp);
        }

        // 统一埋点：Ok 且 response.error 为 None 视为成功；Err 或带 error 视为失败
        let success = result.as_ref().map(|r| r.error.is_none()).unwrap_or(false);
        // P1 #4：传递 trace_id + table 给监控系统（慢查询检测 + 全链路关联）
        let trace_id = req.trace_id.as_deref();
        self.record_metrics(
            is_metrics_op,
            started,
            success,
            &req.operation.to_string(),
            trace_id,
            &req.table,
        );
        result
    }

    /// 实际执行链：预处理 → 路由 → 后置（不含埋点）
    fn execute_dispatch(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // v1.6 S4：response_format 载荷协商校验（None|"json"|"arrow"；非法值拒）。
        // 提前到一切副作用之前——编码协商失败不应消耗幂等键/触发闸门 token。
        if let Some(fmt) = req.response_format.as_deref()
            && fmt != "json"
            && fmt != "arrow"
        {
            return Err(crate::error::PksError::ValidationError(format!(
                "unsupported response_format '{fmt}': valid values are \"json\" (default) and \"arrow\""
            )));
        }

        // plan35：协议版本协商校验（spec §10.3.3）。与 response_format 同一
        // 副作用前位置——版本协商失败同样不消耗幂等键/触发闸门 token。
        // None = 未声明（按当前版本处理，响应零回显）；声明在支持集 → 放行；
        // 更高版本/非法格式 → 拒绝（fail-closed，错误消息含支持集供自愈）。
        if let Err(msg) =
            crate::protocol::DsqpOperation::validate_protocol_version(req.protocol_version.as_deref())
        {
            return Err(crate::error::PksError::ValidationError(msg));
        }

        // 前置处理：幂等 / 缓存 / 表校验 / 确认
        if let Some(cached) = self.check_idempotency_and_cache(req)? {
            return Ok(cached);
        }
        // 错误路径 sentinel 清理守卫（P5 RAII）
        let mut _sentinel =
            IdempotencySentinelGuard::new(self.idempotency_cache(), req.idempotency_key.as_deref());
        if !self.verify_entity_table(req) {
            return Err(crate::error::PksError::TableNotFound(req.table.clone()));
        }
        // Plan37 S1：意图闸门（仅策略表写操作走 L1/L2/L3）
        // 注意：放行戳 guard 必须存活到本次 execute 调用栈结束（覆盖
        // route_operation → execute_delete 的收尾动作放行），故绑定在此。
        let mut _intent_pass_guard: Option<crate::intent_gate::IntentPassGuard> = None;
        if let Some(mut gate_resp) = self.check_intent_gate(req)? {
            // dry_run 契约：闸门拦截也是"校验失败"——valid 须回填 Some(false)，
            // 否则调用方拿到 valid=None 无法区分（dispatch_validate e2e 实锤：
            // dry_run 毁灭性 Delete 缺 meta.why 时 valid 丢失）。pending 挑战
            // 响应 error=None 不受影响（挑战非终态校验结果，valid=None 语义保持）。
            if req.dry_run.unwrap_or(false) && gate_resp.error.is_some() {
                gate_resp.valid = Some(false);
            }
            return Ok(gate_resp);
        } else {
            // check_intent_gate 返回 None = 闸门放行（或非闸门操作）。
            // 仅闸门操作盖章（destructive/危险集请求），非闸门操作零影响。
            // S4：Pass 的 L1 判定（matched|observed）随戳记录，供审计 extend。
            _intent_pass_guard = self.intent_pass_stamp_for(req);
            // ADR-039 internal call 整链预检：Saga/Pipeline 展开步骤集判定，
            // 外层单确认覆盖整链（持戳窗口内执行——内层危险步骤不重发 token）。
            if let Some(mut preflight_resp) = self.intent_preflight_internal_chain(req)? {
                // 同上：dry_run 下整链预检拒绝也回填 valid=false
                if req.dry_run.unwrap_or(false) && preflight_resp.error.is_some() {
                    preflight_resp.valid = Some(false);
                }
                return Ok(preflight_resp);
            }
        }

        // dry_run / explain 在意图闸门之后执行（L1 已观察/验证意图声明）
        if req.dry_run.unwrap_or(false) {
            return Ok(self.execute_dry_run(req));
        }
        if req.explain.unwrap_or(false) {
            return Ok(self.execute_explain(req));
        }

        // A50: 多租户安全沙箱检查 — 仅当已注册沙箱策略时生效（默认开放模式）
        self.check_sandbox(req)?;

        // Plan 23 S23.0：授权检查。生产构建路径恒注入 RbacAuthorizer（engine/mod.rs
        // from_components / config.rs open_with_config），无注入时 fail-closed 拒绝 DML
        // 仅放行只读（dispatch_guard.rs authorize）。
        // v1.6 S3：Admin 操作跳过 RBAC（execute_admin 内有超管校验，不走 RbacAuthorizer）。
        if req.operation != DsqpOperation::Admin {
            self.authorize(req)?;
        }

        // 🔴-17.6/18.116 修复：HookRegistry 钩子闸门——对写操作触发 AuthzHook/FreshnessHook。
        // 与 distributed leader_dml 路径一致（该路径只对写操作调 run_before_gate）。
        if is_write_op(&req.operation)
            && let Some(reg) = self.hook_registry.as_ref()
        {
            let wal_op = dsqp_to_wal_op(&req.operation);
            let mut gate_ctx =
                crate::hooks::HookCtx::request(wal_op, &req.table, req.key.unwrap_or(0));
            // F1 语义对齐：无 task-local 身份（嵌入式直连，宿主即全权）时回退
            // anonymous——与 self.authorize（dispatch_guard.rs）同语义（PUBLIC 角色），
            // 保持嵌入式友好；网络形态经认证边界必带 principal，照常按真实身份过闸。
            // leader_dml 侧不回退（None=fail-closed 拒写，API Key 直连安全决策）。
            if gate_ctx.principal.is_none() {
                gate_ctx.principal = Some(std::sync::Arc::new(
                    crate::auth::principal::Principal::anonymous(),
                ));
            }
            if let Some(Err(e)) = reg.run_before_gate(&gate_ctx) {
                return Err(e);
            }
        }

        // M2: 国密加密守卫提取为独立方法
        self.crypto_pre_check(req)?;

        // PITR 时间旅行：FOR SYSTEM_TIME AS OF 经 PksDialect 解析 → router 注入 as_of。
        // 检测到 as_of 时走 WAL 回放（pitr_scan_as_of），不读当前态。仅 Select。
        if let Some(lsn) = req.as_of {
            if req.operation != DsqpOperation::Select {
                return Err(crate::error::PksError::Internal(
                    "AS OF only supports Select operation".into(),
                ));
            }
            let result = self.execute_pitr_select(req, lsn);
            // PITR 分支提前 return，须手动补 on_access（与正常路径对齐，凡到即记）。
            // sentinel 不替换为结果（PITR 已跳过幂等缓存，见 check_idempotency_and_cache），
            // 由 RAII guard 清理 pending 占位。
            self.record_on_access(req, &result);
            return result;
        }

        // 缓存中毒防护（Phase 2）：Select 在读存储前捕获当前表版本号，put 缓存时
        // 校验——若期间有写提交使版本前进，则放弃缓存写入（结果可能过期，写丢失
        // 比中毒安全）。非 Select 操作无需 fencing。
        let gen_before = if req.operation == DsqpOperation::Select {
            Some(self.read_generation(&req.table))
        } else {
            None
        };

        // 路由分发
        let response = self.route_operation(req)?;

        // 后置处理（含写后缓存失效：handle_write_side_effects 已覆盖 invalidate_table）
        let result = self.finalize_response(req, response, gen_before);
        _sentinel.mark_cleaned();

        // 🔴-17.6/18.116 修复：HookRegistry on_access 记录最终结果（成功/失败）。
        // 与 before_gate 配对，使 AccessLogHook 等在非分布式模式下也能生效。
        self.record_on_access(req, &result);

        result
    }

    /// 🔴-17.6/18.116：on_access 钩子记录（凡到即记，含 PITR 读）。
    /// 提取为独立方法，供 execute_dispatch 正常路径与 execute_pitr_select 共用，
    /// 避免历史快照查询漏记访问日志（违反 AGENTS.md"凡到即记"）。
    fn record_on_access(&self, req: &DsqpRequest, result: &PksResult<DsqpResponse>) {
        if let Some(reg) = self.hook_registry.as_ref() {
            let principal = crate::auth::principal_context::current();
            let access_ctx = crate::hooks::AccessCtx {
                method: req.operation.to_string(),
                path: req.table.clone(),
                agent_id: principal.as_ref().map(|p| p.id.clone()).unwrap_or_default(),
                ip: None,
                principal_id: principal.as_ref().map(|p| p.id.clone()),
                // executor 内部触发点无原始 HTTP 凭证（认证已在边界完成）——置空。
                credential: String::new(),
            };
            let access_result = match result {
                Ok(_) => crate::hooks::AccessResult::Success,
                Err(_) => crate::hooks::AccessResult::Denied,
            };
            reg.run_on_access(&access_ctx, access_result);
        }
    }

    /// Plan 10 M2：记录查询指标（成功/失败 + 延迟 + 查询类型）。
    ///
    /// P1 #4：额外传递 trace_id + table 给监控系统，启用慢查询检测和全链路日志关联。
    ///
    /// 跳过 metrics 自身查询，避免观测自身导致计数膨胀。
    fn record_metrics(
        &self,
        skip: bool,
        started: std::time::Instant,
        success: bool,
        query_type: &str,
        trace_id: Option<&str>,
        table: &str,
    ) {
        if skip {
            return;
        }
        let latency_us = started.elapsed().as_micros() as u64;
        self.metrics
            .record_query_detailed(query_type, success, latency_us, trace_id, table);
    }

    // ─── 前置处理 ───

    /// PITR 时间旅行 Select：WAL 回放到 `as_of` LSN，返回该时刻表状态。
    ///
    /// 不走当前态 scan、不取表读锁、不合并 OCC 工作集（历史快照与未提交写语义冲突——
    /// PITR 读的是"已落盘的过去"，工作集是"未落盘的现在"）。WHERE 过滤在此显式做
    /// （存储层 `pitr_scan_as_of` 返回全量行不过滤），后处理（排序/投影/分页）复用
    /// [`super::select::DsqpExecutor::post_process_select`]，保证与普通 Select 输出一致。
    fn execute_pitr_select(&self, req: &DsqpRequest, lsn: u64) -> PksResult<DsqpResponse> {
        let rows = self.storage.pitr_scan_as_of(&req.table, lsn)?;
        let filters = self.extract_table_filters(&req.filters, &req.table)?;
        let rows = if filters.is_empty() {
            rows
        } else {
            crate::storage::pks_backend::utils::filter::filter_rows(rows, &filters)
        };
        Ok(self.post_process_select(rows, req, true))
    }

    /// 幂等检查 + 模式缓存检查 + 结果缓存查询
    fn check_idempotency_and_cache(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        // PITR 时间旅行（AS OF）：历史快照语义，绝不能命中/写入当前态缓存。
        // fingerprint 不含 as_of，若不短路，PITR 查询会命中相同 (op=Select, table,
        // filters, fields) 的普通 Select 缓存，错误返回当前态数据。故跳过全部缓存。
        if req.as_of.is_some() {
            return Ok(None);
        }
        // 幂等检查（C1：moka IdempotencyCache，有界 + TTL + LRU）
        if let Some(ref key) = req.idempotency_key {
            // check_or_reserve 原子检查 + 预占 pending sentinel：
            // - Hit(resp) → 返回缓存结果
            // - Pending → 另一个请求正在处理，拒绝（防并发双执行）
            // - Miss → 获准执行，sentinel 已插入，finalize 时替换为真实响应
            match self.idempotency_cache().check_or_reserve(key) {
                crate::protocol::IdempotencyHit::Hit(mut cached_resp) => {
                    cached_resp.trace_id = req.trace_id.clone();
                    return Ok(Some(*cached_resp));
                }
                crate::protocol::IdempotencyHit::Pending => {
                    return Err(crate::error::PksError::ValidationError(format!(
                        "request with idempotency_key '{}' is in progress; retry later",
                        key
                    )));
                }
                crate::protocol::IdempotencyHit::Miss => {
                    // 获准执行，继续后续流程
                }
            }
        }

        // 缓存检查（仅 Select）
        if req.operation == DsqpOperation::Select && req.transaction_id().is_none() {
            // ↑ 显式事务内禁用结果缓存：缓存命中会绕过 workspace（既不合并
            // pending 破坏 read-your-writes，也不记 snapshot 使 OCC 读集校验
            // 失去凭据）→ 基于过期缓存值的写覆盖已提交数据（丢失更新，
            // occ_lost_update_repro 复现：validate 无凭据放行 + flush 覆盖）。
            // 事务内 SELECT 一律回源走 workspace_pk_from_storage / merge 路径。
            // 工作项4：原模式缓存（CacheManager.plan_cache，pattern_fingerprint 键）
            // 是只写不读的死代码（命中后 TODO continue 原流程），已删除。
            // 计划缓存统一由 QueryPlanner.plan_cache 承担（planner_core.rs plan()
            // 首行查缓存），两套重复设施合并为生效的一套。

            // 精确值缓存检查
            //（all_fields 被 approx-query 分支的 approx_cache.get 使用）
            #[cfg_attr(not(feature = "approx-query"), allow(unused_variables))]
            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            // BUG 修复（缓存 fp 不一致）：原 GET 用裸 req.table 计算 fingerprint，
            // 而 PUT（finalize_response）用 cache_table_key（带 instance_id 前缀），
            // 两者键不一致 → 缓存永不命中。统一为 cache_table_key，与 PUT 对齐。
            let cache_table = self.cache_table_key(&req.table);
            // 🔴 缓存跨用户中毒修复：fingerprint 必须含主体——过滤模式下不同
            // principal 的同表同 filters 查询结果不同（行级过滤后数据面不同），
            // 共享缓存键会让 alice 命中超管的缓存（或反之）。
            let fp = cache::fingerprint_for_subject(
                &req.operation.to_string(),
                &cache_table,
                &req.filters,
                &req.fields,
                &cache::fingerprint::cache_subject(),
                &req.order_by,
                req.pagination.as_ref(),
                req.distinct,
            );
            if let Some(cached) = self.cache_manager.get_result(&fp) {
                // trace_id 不随缓存回放：请求未携带时按本次请求重新生成
                //（§10.3.11 服务端自动生成语义——缓存命中的响应仍属"本次请求"；
                // 与 enrich 侧同源的 trace_id 模块实现）
                let mut resp = (*cached).clone();
                if req.trace_id.is_none() {
                    resp.trace_id = Some(crate::trace_id::generate_trace_id(
                        self.instance_id,
                        (req.filters.len() as u16) ^ (req.data.to_string().len() as u16),
                    ));
                }
                // 自适应缓存追踪：精确值缓存命中
                self.query_tracker.lock().track(
                    &req.table,
                    &req.operation.to_string(),
                    true,
                    resp.data.len() as u64,
                );
                return Ok(Some(resp));
            }
            // 近似查询缓存：命中时直接解码返回，跳过执行
            #[cfg(feature = "approx-query")]
            if let Some((binary, total)) = self.approx_cache.get(
                &req.table,
                &req.filters,
                &all_fields,
                &req.order_by,
                req.pagination.as_ref(),
                req.distinct,
            ) {
                let rows = approx_query_cache::decode_rows_binary(&binary);
                tracing::debug!(table = %req.table, rows = rows.len(), "approximate-query cache hit");
                // 自适应缓存追踪：近似缓存命中
                self.query_tracker.lock().track(
                    &req.table,
                    &req.operation.to_string(),
                    true,
                    rows.len() as u64,
                );
                return Ok(Some(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: rows,
                    total: Some(total),
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    trace_id: req.trace_id.clone(),
                    ..Default::default()
                }));
            }
        }
        Ok(None)
    }

    /// 实体表存在性检查
    fn verify_entity_table(&self, req: &DsqpRequest) -> bool {
        if matches!(
            req.operation,
            DsqpOperation::Begin
                | DsqpOperation::Commit
                | DsqpOperation::Rollback
                | DsqpOperation::ColumnarCreate
                | DsqpOperation::ColumnarInsert
                | DsqpOperation::ColumnarScan
                | DsqpOperation::ColumnarAggregate
                | DsqpOperation::ColumnarFilter
                | DsqpOperation::Backup
                | DsqpOperation::Restore
                | DsqpOperation::CreateView
                | DsqpOperation::DropView
                | DsqpOperation::QueryView
                | DsqpOperation::DropTable
                | DsqpOperation::Metrics
                | DsqpOperation::Actuate    // BUG-17-1 FIX: Actuate 需跳过表验证，否则安全检查会被绕过
                | DsqpOperation::Admin     // v1.6 S3：admin 双通道跳过表验证（create_table 创建新表，其余读操作不需表）
                | DsqpOperation::GraphAddEdge   // BUG-24-001 FIX: Graph操作跳过表验证，因为graph index动态创建
                | DsqpOperation::GraphQueryEdge
                | DsqpOperation::GraphQueryDegree
                | DsqpOperation::GraphTopNodes    // Phase 5 FIX: 遗漏导致 graph_top_nodes 对动态图表失败
            // DSQP spec §2.6-2.8：memory/watch 族非表操作。watch 事件缓冲按订阅
            // 表名键控（subscription_id→table 映射反查），poll 允许空 table；
            // memory 走 agent_memory 内部存储，不走 entity_graph。
            | DsqpOperation::Observe
            | DsqpOperation::Subscribe
            | DsqpOperation::Remember
            | DsqpOperation::Recall
            | DsqpOperation::Forget
            | DsqpOperation::GraphMatch    // v3.9: GraphStore 原生查询，KG 图动态创建
            | DsqpOperation::GraphKhop
            | DsqpOperation::GraphShortestPath
            | DsqpOperation::GraphPageRank
            // Kg* 系列：kg_graphs 内存注册表 get_or_create 动态建图（kg_ops.rs），
            // 不走 entity_graph 表——遗漏导致首次 KgAddTriple 即 TableNotFound。
            // 与 Graph* 豁免同语义（BUG-24-001/Phase 5 先例：动态图操作跳过表验证）。
            | DsqpOperation::KgAddTriple
            | DsqpOperation::KgQuery
            | DsqpOperation::KgPathQuery
            | DsqpOperation::KgTransitiveClosure
            | DsqpOperation::KgForwardReason
            | DsqpOperation::KgStats
                // v5.0: 空间索引操作列存表，不走 entity_graph 验证
                | DsqpOperation::SpatialBuildIndex
                | DsqpOperation::SpatialSearch
                | DsqpOperation::SpatialKnn
                | DsqpOperation::SpatialPersist
        ) {
            return true;
        }
        // B22: 向量操作（VectorCompact/VectorRangeSearch/DedupVector/BatchVectorSearch/VectorMerge）
        // 仍需验证表存在，避免对不存在的表执行产生不确定行为
        // P4.R1：改为查询实例级 entity_graph，杜绝跨实例共享全局注册表
        self.entity_graph.get(&req.table).is_some()
    }

    /// Plan37 S1/S2：意图闸门预检（毁灭性写操作进入 L1/L2/L3）。
    ///
    /// - 非写操作直接跳过
    /// - 非毁灭性写操作（有 filter 的 Delete、普通 Insert/Update）直接跳过
    /// - 毁灭集 = §3 D4 机制判定：delete 空 filters / drop_table / drop_view /
    ///   restore，以及 v1.5 危险集沿用（backup / vector_compact / dedup_vector），
    ///   全部走 IntentGate（S2 删除 check_dangerous_confirm 后唯一确认通道）
    fn check_intent_gate(
        &self,
        req: &DsqpRequest,
    ) -> PksResult<Option<DsqpResponse>> {
        // v1.5 危险集沿用（D4「沿用现行危险集，全部改走闸门」）：
        // 这些操作无条件毁灭性（重写存储/覆盖库），不依赖 filters 判定。
        // F46 接线补洞：admin 通道的 backup/restore（Admin+action 形态）
        // 与独立 Backup/Restore 操作是**同一能力**——闸门只认操作枚举时，
        // admin 通道成了绕过挑战-响应的旁路（同能力双通道只护一条）。
        let admin_dangerous = req.operation == DsqpOperation::Admin
            && matches!(req.action.as_deref(), Some("backup") | Some("restore"));
        let unconditionally_dangerous = matches!(
            req.operation,
            DsqpOperation::Backup
                | DsqpOperation::Restore
                | DsqpOperation::VectorCompact
                | DsqpOperation::DedupVector
        ) || admin_dangerous;
        // §10.3.16：actuate 默认不入闸门——仅部署标记 destructive 的 action
        //（PKS_ACTUATE_DESTRUCTIVE）视同危险集过 L1/L2/L3。spec：判定机制
        // 而非名单，名单由部署配置；actuate 无表语义，闸门查策略用空表名
        //（无策略 = observe 语义放行 + 审计）。
        let actuate_destructive = req.operation == DsqpOperation::Actuate
            && req
                .data
                .get("action")
                .and_then(|v| v.as_str())
                .is_some_and(Self::actuate_is_destructive);
        if !is_write_op(&req.operation) && !actuate_destructive && !admin_dangerous {
            return Ok(None);
        }
        let destructive = matches!(
            req.operation,
            DsqpOperation::Delete | DsqpOperation::DropTable | DsqpOperation::DropView
        ) && req.filters.is_empty();
        // §10.3.16：携带 confirm_token 的写请求一律走闸门验 token（指纹含
        // filters 全值）——此前非毁灭请求的 token 被静默忽略，换 filters
        // 复用旧 token 会直接执行（指纹校验被旁路）
        let has_confirm_token = req
            .meta
            .as_ref()
            .and_then(|m| m.confirm_token.as_deref())
            .is_some_and(|t| !t.is_empty());
        if !destructive && !unconditionally_dangerous && !actuate_destructive && !has_confirm_token
        {
            // v1.6 S5：enforce 档表的非毁灭写也过 L1 标签匹配——IntentDefenseHook
            // 拦"enforce 表缺放行戳直写"，主闸门必须给合规写盖章，否则普通
            // Insert/Update 会被防线误拦。L1-only：非毁灭不走 L2 pending/L3
            // （影响确认是毁灭性操作专属治理）。
            //
            // F11（DSQP spec §10.3.16 治理档位收口）：observe 档同样做 L1——
            // 命中记 matched、不命中记 **observed 并继续执行**（响应 warnings
            // 由 dispatch_post enrich 按 stamp 回传 INTENT_MISMATCH），而非
            // 静默放行无痕。
            if let Ok(Some(p)) = self.intent_policy_store.get(&req.table)
                && matches!(
                    p.governance_mode,
                    crate::intent_gate::GovernanceMode::Enforce
                        | crate::intent_gate::GovernanceMode::Observe
                )
            {
                let meta_why = req.meta.as_ref().and_then(|m| m.why.as_deref());
                let reject = |code: crate::protocol::DsqpErrorCode, message: String| {
                    Some(DsqpResponse {
                        status: "error".into(),
                        operation: req.operation.to_string(),
                        table: req.table.clone(),
                        error: Some(message),
                        error_code: Some(code),
                        retryable: Some(false),
                        ..Default::default()
                    })
                };
                let Some(why) = meta_why else {
                    // 缺 why：enforce 拒；observe 档缺 why 记 observed 放行 +
                    // warning（spec：why 是"毁灭性"专属最小声明，非毁灭写在
                    // observe 档属提醒面不属拦截面）
                    if p.governance_mode == crate::intent_gate::GovernanceMode::Enforce {
                        return Ok(reject(
                            crate::protocol::DsqpErrorCode::MetaWhyRequired,
                            format!(
                                "table '{}' is under enforce-mode intent governance; \
                                 writes require meta.why (intent label) declared",
                                req.table
                            ),
                        ));
                    }
                    self.set_gate_match_result("observed");
                    return Ok(None);
                };
                if !crate::protocol::is_valid_why_label(why) {
                    if p.governance_mode == crate::intent_gate::GovernanceMode::Enforce {
                        return Ok(reject(
                            crate::protocol::DsqpErrorCode::MetaWhyRequired,
                            format!(
                                "meta.why '{why}' is not a valid intent label \
                                 (expected ^[a-z][a-z0-9_]*$)"
                            ),
                        ));
                    }
                    self.set_gate_match_result("observed");
                    return Ok(None);
                }
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                if !p.matches(Some(why), now) {
                    if p.governance_mode == crate::intent_gate::GovernanceMode::Enforce {
                        return Ok(reject(
                            crate::protocol::DsqpErrorCode::IntentMismatch,
                            format!(
                                "intent label '{why}' is not in the enforced policy of \
                                 table '{}'; contact admin to grant or adjust the label",
                                req.table
                            ),
                        ));
                    }
                    self.set_gate_match_result("observed");
                    return Ok(None);
                }
                // L1 通过：记录判定并放行（stamp 由 intent_pass_stamp_for 补盖）
                self.set_gate_match_result("matched");
            }
            return Ok(None);
        }
        let policy = self.intent_policy_store.get(&req.table)?;
        let estimated_rows = match req.operation {
            DsqpOperation::Insert
            | DsqpOperation::Upsert
            | DsqpOperation::BulkInsert
            | DsqpOperation::BulkUpsert => 0,
            // 毁灭 delete（空 filters）= 全表删除——影响行数 = 当前表行数。
            // L2 影响预计算与 TOCTOU 复核的基线值，此前恒 0 占位：
            // pending 摘要失真 + 复核永远 Within（行数膨胀不设防）。
            DsqpOperation::Delete if req.filters.is_empty() => {
                self.storage.count(&req.table).unwrap_or(0)
            }
            _ => 0,
        };
        let subject = crate::intent_gate::gate::current_subject();
        // ADR-039 token 生命周期审计接线：gate 内 token_issued/consumed/
        // invalidated/blocked 事件经此闭包落 AuditLogManager（operation 前缀
        // intent_gate: 区分于业务操作审计；详情进 extend）。
        let audit_mgr = std::sync::Arc::clone(&self.audit_manager);
        let audit_subject = subject.clone();
        let audit_cb = move |ev: crate::intent_gate::gate::AuditEvent| {
            let input = crate::protocol::audit_log::AuditInput {
                operation: &format!("intent_gate:{}", ev.kind),
                table: &ev.table,
                filters: &std::collections::HashMap::new(),
                result: "ok",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: Some(&serde_json::json!({
                    "subject": ev.subject,
                    "detail": ev.detail,
                })),
                old_value: None,
                new_value: None,
            };
            if let Err(e) = audit_mgr.audit(&audit_subject, input) {
                tracing::warn!(error = %e, kind = ev.kind, "token 生命周期审计写入失败");
            }
        };
        let g = crate::intent_gate::GateRequest {
            req,
            subject,
            destructive: destructive || unconditionally_dangerous || actuate_destructive,
            estimated_rows,
            audit: Some(&audit_cb),
        };
        match self.intent_gate.check(&g, policy.as_ref()) {
            crate::intent_gate::GateOutcome::Pass { intent_match_result } => {
                // S4：L1 判定随放行戳 thread_local 记录（stamp 与本调用同线程，
                // intent_pass_stamp_for 在 else 分支立即读取）。
                self.set_gate_match_result(intent_match_result);
                Ok(None)
            }
            crate::intent_gate::GateOutcome::Pending {
                impact,
                token,
                expires_at_unix,
            } => {
                let resp = DsqpResponse::pending_confirmation(
                    &req.operation.to_string(),
                    &req.table,
                    impact.to_json(),
                    token,
                    expires_at_unix.to_string(),
                );
                // §10.3.16 幂等 × pending 规则 1：pending 状态入幂等缓存——
                // 同键重试返回相同 pending 响应（含同一 token，不换发）。
                // 此前 pending 不落缓存，同键重走闸门换发新 token。
                if let Some(key) = req.idempotency_key.as_deref() {
                    self.idempotency_cache().finalize(key, &resp);
                }
                Ok(Some(resp))
            }
            crate::intent_gate::GateOutcome::Reject { code, message } => {
                let retryable = code.retryable();
                Ok(Some(DsqpResponse {
                    status: "error".into(),
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(message),
                    error_code: Some(code),
                    retryable: Some(retryable),
                    ..Default::default()
                }))
            }
        }
    }

    /// internal call 整链预检（ADR-039）：Saga/Pipeline 外层请求展开步骤集，
    /// 每个危险步骤按 (表, 操作) 独立过意图闸门语义判定——**外层单确认覆盖整链**：
    /// token 永远只发在外层请求，内层步骤经 meta 透传继承外层声明（不重发
    /// token 不二次挑战）。预检发现任何步骤会被拒/挑战时，直接把该判定作为
    /// 外层响应返回（pending 挑战或拒绝），步骤零执行。
    ///
    /// 返回 None = 整链可执行（外层已过闸或步骤全非危险且非 enforce 表）。
    fn intent_preflight_internal_chain(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        // 展开步骤集：(operation, table, filters 空?)
        let mut steps: Vec<(String, String, bool)> = Vec::new(); // (op_str, table, filters_empty)
        match req.operation {
            DsqpOperation::Saga => {
                for s in &req.steps {
                    steps.push((s.operation.clone(), s.table.clone(), s.filters.is_empty()));
                }
            }
            DsqpOperation::Pipeline => {
                for s in &req.pipeline_steps {
                    steps.push((s.operation.clone(), s.table.clone(), s.filters.is_empty()));
                }
                if let Some(par_map) = &req.pipeline_steps_parallel {
                    for s in par_map.values() {
                        steps.push((s.operation.clone(), s.table.clone(), s.filters.is_empty()));
                    }
                }
            }
            _ => return Ok(None),
        }
        if steps.is_empty() {
            return Ok(None);
        }
        // 逐步骤语义判定：危险步骤查策略走 L1；enforce 表写入同（S5 防线内层也生效）
        for (op_str, table, filters_empty) in &steps {
            let Ok(op) = op_str.parse::<DsqpOperation>() else {
                continue; // 未知操作名由内层执行时报错，预检不拦
            };
            let dangerous = (matches!(
                op,
                DsqpOperation::Delete | DsqpOperation::DropTable | DsqpOperation::DropView
            ) && *filters_empty)
                || matches!(
                    op,
                    DsqpOperation::Backup
                        | DsqpOperation::Restore
                        | DsqpOperation::VectorCompact
                        | DsqpOperation::DedupVector
                );
            let enforce_write = is_write_op(&op);
            if !dangerous && !enforce_write {
                continue;
            }
            let policy = self.intent_policy_store.get(table)?;
            // enforce 档 + （危险步骤 | 任意写步骤）→ 外层声明匹配 why 才放行。
            // 判据统一用「外层 meta.why 匹配」而非放行戳：外层 Saga/Pipeline
            // 本身不是闸门操作（永不持戳），但内层步骤语义上继承外层声明——
            // ADR-039 整链单确认：声明在外层验一次，内层零重发。
            let under_enforce = policy
                .as_ref()
                .is_some_and(|p| p.governance_mode == crate::intent_gate::GovernanceMode::Enforce);
            if !under_enforce {
                continue; // observe/无策略：整链放行（毁灭性主闸门语义覆盖外层）
            }
            let meta_why = req.meta.as_ref().and_then(|m| m.why.as_deref());
            let why_ok = meta_why
                .map(|w| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    crate::protocol::is_valid_why_label(w)
                        && policy
                            .as_ref()
                            .is_some_and(|p| p.matches(Some(w), now))
                })
                .unwrap_or(false);
            if !why_ok {
                return Ok(Some(DsqpResponse {
                    status: "error".into(),
                    operation: req.operation.to_string(),
                    table: table.clone(),
                    error: Some(format!(
                        "pipeline step '{op_str}' on table '{table}' is under enforce-mode \
                         intent governance; declare matching meta.why on the outer request"
                    )),
                    error_code: Some(crate::protocol::DsqpErrorCode::MetaWhyRequired),
                    retryable: Some(false),
                    ..Default::default()
                }));
            }
        }
        Ok(None)
    }

    /// 闸门放行后按需盖章。两类操作需要戳：
    /// ①毁灭集/危险集（原 v1.6 主闸门覆盖面）；
    /// ②enforce 档表的非毁灭写（S5：IntentDefenseHook 按"enforce 表缺戳即拦"
    ///   防直写绕闸——主闸门 L1 通过的合规写必须持戳过防线）。
    /// S4：读取 check_intent_gate 记录的 L1 判定（matched|observed）随戳传递。
    fn intent_pass_stamp_for(
        &self,
        req: &DsqpRequest,
    ) -> Option<crate::intent_gate::IntentPassGuard> {
        let in_gate = (matches!(
            req.operation,
            DsqpOperation::Delete | DsqpOperation::DropTable | DsqpOperation::DropView
        ) && req.filters.is_empty())
            || matches!(
                req.operation,
                DsqpOperation::Backup
                    | DsqpOperation::Restore
                    | DsqpOperation::VectorCompact
                    | DsqpOperation::DedupVector
            );
        if in_gate {
            // 非闸门操作无记录（None）时按 matched 退化（审计口径保守值）；
            // take 语义取走后，stamp_intent_pass 盖章时重新写入（防 audit 侧空读）。
            let m = self.take_gate_match_result().unwrap_or("matched");
            crate::intent_gate::stamp::record_gate_match(m);
            Some(crate::intent_gate::stamp_intent_pass())
        } else {
            // enforce 档非毁灭写：check_intent_gate 已做 L1（记录过判定），
            // 此处查策略档位决定是否盖章（observe/无策略 = 不盖，零开销）。
            let enforce_write = is_write_op(&req.operation)
                && matches!(
                    self.intent_policy_store.get(&req.table),
                    Ok(Some(p)) if p.governance_mode == crate::intent_gate::GovernanceMode::Enforce
                );
            if enforce_write {
                let m = self.take_gate_match_result().unwrap_or("matched");
                crate::intent_gate::stamp::record_gate_match(m);
                return Some(crate::intent_gate::stamp_intent_pass());
            }
            None
        }
    }

    /// S4：check_intent_gate 的 Pass 判定暂存（thread_local，同 execute
    /// 调用栈内 write→take 配对；Cell 字段不可行——executor 需跨线程 Sync）。
    fn set_gate_match_result(&self, m: &'static str) {
        crate::intent_gate::stamp::record_gate_match(m);
    }

    /// S4：取出 Pass 判定（take 语义防跨请求残留；None = 非闸门操作）。
    fn take_gate_match_result(&self) -> Option<&'static str> {
        crate::intent_gate::stamp::take_gate_match()
    }

    // ─── 路由分发 ───

    /// 智能路由分发：按操作类型分发到对应处理器
    // B80: match 已穷尽所有 DsqpOperation 变体，`op =>` 兜底分支在当前代码中
    // 是 unreachable。但保留它是为了**向前兼容防御**：新增枚举变体时若忘记添加
    // match 分支，兜底会返回"尚未实现"错误而非编译失败，避免破坏性变更。
    // 因此保留 #[allow(unreachable_patterns)] 并在此明确记录设计意图。
    #[allow(unreachable_patterns, clippy::too_many_lines)]
    fn route_operation(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(match &req.operation {
            // 基础 CRUD
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
            // W8：批量操作复用单条路径（execute_insert 已支持 data 数组批量写入）
            DsqpOperation::BulkInsert => self.execute_insert(req)?,
            DsqpOperation::BulkUpsert => self.execute_upsert(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,

            // 事务管理
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            DsqpOperation::Saga => self.execute_saga(req)?,
            DsqpOperation::Pipeline => self.execute_pipeline(req)?,

            // 向量检索
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            #[cfg(all(feature = "vector-search", feature = "fulltext"))]
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            #[cfg(all(feature = "vector-search", feature = "fulltext"))]
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,

            // Agent Memory
            #[cfg(feature = "ai-native")]
            DsqpOperation::Observe => self.execute_observe(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Subscribe => self.execute_subscribe(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Remember => self.execute_remember(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Recall => self.execute_recall(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Forget => self.execute_forget(req)?,

            // 外部动作和远程调用
            DsqpOperation::Actuate => self.execute_actuate(req)?,
            DsqpOperation::Call => self.execute_call(req)?,

            // Auto-Embed
            #[cfg(feature = "ai-native")]
            DsqpOperation::AutoEmbedConfig => self.execute_auto_embed_config(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::AutoEmbedStatus => self.execute_auto_embed_status(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::AutoEmbed => self.execute_auto_embed(req)?,

            // GraphRAG
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagBatchSearch => self.execute_graph_rag_batch_search(req)?,

            // DiskANN
            #[cfg(feature = "vector-search")]
            DsqpOperation::DiskAnnSearch => self.execute_diskann_search(req)?,

            // v5.0: 空间索引（R-Tree）
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialBuildIndex => {
                super::spatial_ops::execute_spatial_build_index(self, req)?
            }
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialSearch => super::spatial_ops::execute_spatial_search(self, req)?,
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialKnn => super::spatial_ops::execute_spatial_knn(self, req)?,
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialPersist => {
                super::spatial_ops::execute_spatial_persist(self, req)?
            }

            // 图操作
            #[cfg(feature = "graph")]
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphMatch => self.execute_graph_match(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphKhop => self.execute_graph_khop(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphShortestPath => self.execute_graph_shortest_path(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphPageRank => self.execute_graph_pagerank(req)?,

            // 知识图谱
            #[cfg(feature = "graph")]
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgPathQuery => self.execute_kg_path_query(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgTransitiveClosure => self.execute_kg_transitive_closure(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgForwardReason => self.execute_kg_forward_reason(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgStats => self.execute_kg_stats(req)?,

            // 去重
            DsqpOperation::DedupCheck => self.execute_dedup_check(req)?,
            DsqpOperation::DedupFind => self.execute_dedup_find(req)?,

            // ALT-Index
            #[cfg(feature = "learned-index")]
            DsqpOperation::AltIndexBuild => self.execute_alt_index_build(req)?,
            #[cfg(feature = "learned-index")]
            DsqpOperation::AltIndexLookup => self.execute_alt_index_lookup(req)?,
            #[cfg(feature = "learned-index")]
            DsqpOperation::AltIndexStats => self.execute_alt_index_stats(req)?,

            // CAMAL 调优
            DsqpOperation::CamalTune => self.execute_camal_tune(req)?,
            DsqpOperation::CamalStatus => self.execute_camal_status(req)?,

            // 列存操作
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,
            // 十四期：DSQP 原生列式查询（谓词+GROUP BY 聚合直打 ChunkColumn，零 Arrow 边界）
            DsqpOperation::PaxQuery => self.execute_pax_query(req)?,
            DsqpOperation::ColumnarAggregate => self.execute_columnar_aggregate(req)?,
            DsqpOperation::ColumnarFilter => self.execute_columnar_filter(req)?,

            // 备份/恢复
            DsqpOperation::Backup => self.execute_backup(req)?,
            DsqpOperation::Restore => self.execute_restore(req)?,

            // 索引维护
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorCompact => self.execute_vector_compact(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorRangeSearch => self.execute_vector_range_search(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::DedupVector => self.execute_vector_dedup(req)?,

            // v3.8 论文优化
            #[cfg(feature = "vector-search")]
            DsqpOperation::BatchVectorSearch => self.execute_batch_vector_search(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorMerge => self.execute_vector_merge(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorStats => self.execute_vector_stats(req)?,
            #[cfg(feature = "mat-view")]
            DsqpOperation::CreateView => self.execute_create_view(req)?,
            #[cfg(feature = "mat-view")]
            DsqpOperation::DropView => self.execute_drop_view(req)?,
            #[cfg(feature = "mat-view")]
            DsqpOperation::QueryView => self.execute_query_view(req)?,
            DsqpOperation::DropTable => self.execute_drop_table(req)?,

            // Plan 10 M3：metrics 查询
            DsqpOperation::Metrics => self.execute_metrics(req)?,

            // v1.6 S3：admin 双通道（DSQP Admin + MCP admin 工具；两入口一实现）
            DsqpOperation::Admin => self.execute_admin(req)?,

            // 未实现操作
            // B80: 兜底分支返回 Err 而非 Ok(error_response)，让调用方能区分"成功执行但返回错误状态"和"操作不支持"
            op => {
                return Err(crate::error::PksError::InvalidOperation(format!(
                    "operation '{}' is not yet implemented",
                    op
                )));
            }
        })
    }

    // ─── 后置处理 ───
    // 后置处理方法（finalize_response 等）已移至 dispatch_post.rs
}

#[cfg(test)]
mod dispatch_route_tests {
    use super::*;
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        // Plan 23 S23.0：fail-closed——无 Authorizer 拒 DML，测试注入默认 RBAC
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        // 建表：id PK + name
        e.entity_graph.insert(
            "users".into(),
            crate::entity::EntityDef {
                table_name: "users".into(),
                fields: vec![
                    crate::entity::FieldDef {
                        name: "id".into(),
                        field_type: crate::entity::FieldType::I64,
                        primary_key: true,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "name".into(),
                        field_type: crate::entity::FieldType::String,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        let _ = e.storage.create_table(&e.entity_graph.get("users").unwrap());
        e
    }

    /// DML 需已验证身份（super_admin）——与 dispatch_guard.rs 集成测试同款 scope
    fn exec_as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn req(op: DsqpOperation, table: &str, data: serde_json::Value) -> DsqpRequest {
        req_f(op, table, data, HashMap::new())
    }

    fn req_f(
        op: DsqpOperation,
        table: &str,
        data: serde_json::Value,
        filters: HashMap<String, serde_json::Value>,
    ) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: table.into(),
            via: HashMap::new(),
            data,
            filters,
            ..Default::default()
        }
    }

    fn filter_id(id: i64) -> HashMap<String, serde_json::Value> {
        HashMap::from([("id".to_string(), json!(id))])
    }

    #[test]
    fn unknown_table_rejected_before_routing() {
        let e = executor();
        let r = req(
            DsqpOperation::Select,
            "no_such_table",
            json!({"filter": {}}),
        );
        let err = e.execute(&r).unwrap_err();
        assert!(
            err.to_string().contains("no_such_table"),
            "表校验先于路由: {err}"
        );
    }

    #[test]
    fn insert_select_update_delete_full_cycle() {
        let e = executor();
        exec_as_admin(&e, |e| {
            // Insert
            let r = req(
                DsqpOperation::Insert,
                "users",
                json!({"data": {"id": 1, "name": "alice"}}),
            );
            let resp = e.execute(&r).expect("insert");
            assert!(resp.error.is_none(), "{:?}", resp.error);

            // Select
            let r = req_f(
                DsqpOperation::Select,
                "users",
                json!({}),
                filter_id(1),
            );
            let resp = e.execute(&r).expect("select");
            assert!(resp.error.is_none());
            assert!(!resp.data.is_empty(), "能查回刚插入的行");

            // Update（filters 顶层字段——全表保护拒绝空 filter）
            let r = req_f(
                DsqpOperation::Update,
                "users",
                json!({"name": "alice2"}),
                filter_id(1),
            );
            let resp = e.execute(&r).expect("update");
            assert!(resp.error.is_none(), "{:?}", resp.error);

            // Delete
            let r = req_f(
                DsqpOperation::Delete,
                "users",
                json!({}),
                filter_id(1),
            );
            let resp = e.execute(&r).expect("delete");
            assert!(resp.error.is_none(), "{:?}", resp.error);

            // 删后查空
            let r = req_f(
                DsqpOperation::Select,
                "users",
                json!({}),
                filter_id(1),
            );
            let resp = e.execute(&r).expect("select after delete");
            assert!(resp.data.is_empty(), "删除后不可见");
        })
    }

    #[test]
    fn invalid_response_format_rejected_pre_side_effect() {
        let e = executor();
        let mut r = req(
            DsqpOperation::Insert,
            "users",
            json!({"data": {"id": 9, "name": "x"}}),
        );
        r.response_format = Some("yaml".into());
        let err = e.execute(&r).unwrap_err();
        assert!(err.to_string().contains("response_format"), "{err}");
    }

    #[test]
    fn idempotency_key_replays_first_response() {
        let e = executor();
        exec_as_admin(&e, |e| {
            let mut r1 = req(
                DsqpOperation::Insert,
                "users",
                json!({"data": {"id": 5, "name": "idem"}}),
            );
            r1.idempotency_key = Some("idem-key-1".into());
            let resp1 = e.execute(&r1).expect("first insert");
            assert!(resp1.error.is_none());

            // 同 key 不同 body：幂等缓存直接回放首次响应
            let mut r2 = req(
                DsqpOperation::Insert,
                "users",
                json!({"data": {"id": 6, "name": "other"}}),
            );
            r2.idempotency_key = Some("idem-key-1".into());
            let resp2 = e.execute(&r2).expect("replay");
            assert!(resp2.error.is_none(), "幂等回放不报错");

            // 二次 body 不应生效（表里只有 id=5）
            let r3 = req_f(
                DsqpOperation::Select,
                "users",
                json!({}),
                filter_id(6),
            );
            let resp3 = e.execute(&r3).expect("select id6");
            assert!(resp3.data.is_empty(), "幂等重放不执行第二次插入");
        })
    }

    #[test]
    fn dry_run_returns_validation_without_side_effect() {
        let e = executor();
        exec_as_admin(&e, |e| {
            let mut r = req(
                DsqpOperation::Insert,
                "users",
                json!({"data": {"id": 77, "name": "dry"}}),
            );
            r.dry_run = Some(true);
            let resp = e.execute(&r).expect("dry run");
            let _ = resp;
            // dry_run 不落盘
            let r2 = req_f(
                DsqpOperation::Select,
                "users",
                json!({}),
                filter_id(77),
            );
            let resp2 = e.execute(&r2).expect("select");
            assert!(resp2.data.is_empty(), "dry_run 不产生副作用");
        })
    }

    #[test]
    fn metrics_operation_self_query() {
        let e = executor();
        let r = req(DsqpOperation::Metrics, "", json!({}));
        let resp = e.execute(&r);
        // Metrics 自身查询不计入指标（不膨胀），成功或特定错误都可接受，
        // 关键是不 panic 且返回路径闭环
        let _ = resp;
    }
}

#[cfg(test)]
mod dispatch_txn_route_tests {
    use super::*;
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        e.entity_graph.insert(
            "acct".into(),
            crate::entity::EntityDef {
                table_name: "acct".into(),
                fields: vec![crate::entity::FieldDef {
                    name: "id".into(),
                    field_type: crate::entity::FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        let _ = e.storage.create_table(&e.entity_graph.get("acct").unwrap());
        e
    }

    fn req(op: DsqpOperation, table: &str, via: HashMap<String, String>) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: table.into(),
            via,
            data: json!({}),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn begin_txn(e: &DsqpExecutor) -> String {
        let r = req(DsqpOperation::Begin, "acct", HashMap::new());
        let resp = e.execute(&r).expect("begin");
        resp.data
            .first()
            .and_then(|d| d.get("transaction_id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn commit_without_txn_id_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let r = req(DsqpOperation::Commit, "acct", HashMap::new());
            let err = e.execute(&r).unwrap_err();
            assert!(err.to_string().contains("transaction_id"), "{err}");
        })
    }

    #[test]
    fn begin_commit_lifecycle() {
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin_txn(e);
            assert!(!txn.is_empty(), "begin 返回事务 ID");
            let via = HashMap::from([("transaction_id".to_string(), txn.clone())]);
            let r = req(DsqpOperation::Commit, "acct", via);
            let resp = e.execute(&r).expect("commit");
            assert!(resp.error.is_none(), "{:?}", resp.error);
        })
    }

    #[test]
    fn begin_rollback_lifecycle() {
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin_txn(e);
            let via = HashMap::from([("transaction_id".to_string(), txn)]);
            let r = req(DsqpOperation::Rollback, "acct", via);
            let resp = e.execute(&r).expect("rollback");
            assert!(resp.error.is_none(), "{:?}", resp.error);
        })
    }

    #[test]
    fn double_commit_same_txn_is_safe() {
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin_txn(e);
            let via = HashMap::from([("transaction_id".to_string(), txn.clone())]);
            let r1 = req(DsqpOperation::Commit, "acct", via.clone());
            assert!(e.execute(&r1).is_ok(), "首次 commit");
            // 二次 commit 同一事务：BitcaskBackend 宽容语义（幂等不报错），
            // 关键契约 = 不 panic 且不破坏状态
            let _ = e.execute(&r2_placeholder(&txn));
        })
    }

    fn r2_placeholder(txn: &str) -> DsqpRequest {
        req(
            DsqpOperation::Commit,
            "acct",
            HashMap::from([("transaction_id".to_string(), txn.to_string())]),
        )
    }

    #[test]
    fn upsert_routes_and_persists() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = req(DsqpOperation::Upsert, "acct", HashMap::new());
            r.data = json!({"data": {"id": 42}});
            let resp = e.execute(&r).expect("upsert");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            // 二次 upsert 同 key 幂等（不报错）
            let resp2 = e.execute(&r).expect("upsert again");
            assert!(resp2.error.is_none());
        })
    }

    #[test]
    fn aggregate_routes_on_empty_table() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = req(DsqpOperation::Aggregate, "acct", HashMap::new());
            r.aggregate = Some(crate::protocol::AggregateSpec {
                aggregates: vec![crate::protocol::AggregateField {
                    function: crate::protocol::AggregateFunction::Count,
                    field: Some("id".into()),
                    alias: None,
                }],
                group_by: vec![],
                having: HashMap::new(),
            });
            let resp = e.execute(&r).expect("aggregate");
            // 空表 count=0 也应成功路由（错误即路由断）
            let _ = resp;
        })
    }
}

// plan41.1 P0 批次J：PITR as_of 分支 + intent gate dispatch 预检双档 + pipeline enforce 拒绝
#[cfg(test)]
#[path = "dispatch_cov_tests.rs"]
mod dispatch_cov_tests;

// plan41.1 P0 批次M：意图闸门主路径 pending/幂等 + 无条件危险集 + DropTable
#[cfg(test)]
#[path = "dispatch_m_cov_tests.rs"]
mod dispatch_m_cov_tests;
