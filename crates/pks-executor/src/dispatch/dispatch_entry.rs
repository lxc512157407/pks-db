use super::*;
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
                error_code: Some(crate::protocol::DsqpErrorCode::Unknown(
                    e.code().to_string(),
                )),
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
    pub(crate) fn execute_dispatch(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // plan64 切片6c（只读副本形态）：read_only 置位时拒绝全部写/事务/
        // 管理面——只读副本的契约是"数据面可读、零变更"（含无 Begin——
        // 只读事务在 SQL 门由 router 侧空事务承接，DSQP 面直接拒）。
        // 放行 = is_write_op 之外的读面 + 观测（Metrics/Explain/status 族）。
        if self.read_only.load(std::sync::atomic::Ordering::Acquire)
            && (super::is_write_op(&req.operation)
                || matches!(
                    req.operation,
                    DsqpOperation::Begin
                        | DsqpOperation::Commit
                        | DsqpOperation::Rollback
                        | DsqpOperation::Savepoint
                        | DsqpOperation::RollbackToSavepoint
                        | DsqpOperation::ReleaseSavepoint
                        | DsqpOperation::Saga
                        | DsqpOperation::Pipeline
                        | DsqpOperation::Actuate
                        | DsqpOperation::Call
                        | DsqpOperation::Admin
                ))
        {
            return Err(crate::error::PksError::ValidationError(
                pks_common::i18n::msg(
                    "this replica is read-only (opened with open_readonly); write/transaction/admin operations are rejected",
                    &[],
                ),
            ));
        }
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
        if let Err(msg) = crate::protocol::DsqpOperation::validate_protocol_version(
            req.protocol_version.as_deref(),
        ) {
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

        // P1-H1（codeview 2026-09-27）：**读路径钩子收敛到 dispatch 咽喉点**。
        //
        // 修复前 on_query/before_scan 只散落在 select_core 的 JOIN / 单表两个
        // 分支里，其余读路径（Arrow 直通、PK 点查短路、compound、Aggregate、
        // Vector/Graph/KG/Columnar/空间检索）**完全不过读钩子**——SQL 防火墙
        // 与查询限流类的 Deny 钩子形同虚设（fail-open）。收敛后任一条读路径
        // 都在此过闸；select_core 内的重复调用已删除（避免双触发：审计重复
        // 记账、限流双倍扣减）。
        //
        // 语义取舍：before_scan 由"计划确定后"提前到"路由前"。钩子拿到的
        // QueryCtx 本来就不含计划细节（只有 statement/tables/principal/
        // column_source_map），故信息零损失；换来的是无路径可绕。
        if is_read_op(&req.operation)
            && let Some(reg) = self.hook_registry.as_ref()
        {
            let mut tables = vec![req.table.clone()];
            tables.extend(self.detect_join_tables(req));
            let qctx = crate::hooks::QueryCtx {
                // P1-H3 待办：statement 仍是表名而非 SQL 原文（既有语义，
                // 收敛时保持不变，避免顺带改变防火墙钩子的匹配口径）。
                statement: req.query_description(),
                tables,
                principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                column_source_map: self.column_source_map(req),
            };
            if let Some(Err(e)) = reg.run_on_query(&qctx) {
                return Err(e);
            }
            if let Some(Err(e)) = reg.run_before_scan(&qctx) {
                return Err(e);
            }
        }

        // M2: 国密加密守卫提取为独立方法
        self.crypto_pre_check(req)?;

        // PITR 时间旅行：FOR SYSTEM_TIME AS OF 经 PksDialect 解析 → router 注入 as_of。
        // 检测到 as_of 时走历史视图，不读当前态。仅 Select。
        // plan64 双语法：as_of_commit_ts=true → 文件快照代际轴（scan_table_as_of）；
        // 默认 false → WAL 回放轴（pitr_scan_as_of，原语义）。
        if let Some(as_of_value) = req.as_of {
            if req.operation != DsqpOperation::Select {
                return Err(crate::error::PksError::Internal(
                    "AS OF only supports Select operation".into(),
                ));
            }
            let result = if req.as_of_commit_ts.unwrap_or(false) {
                self.execute_snapshot_as_of_select(req, as_of_value)
            } else {
                self.execute_pitr_select(req, as_of_value)
            };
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

        // 索引缓存维护（Phase 2 增量化，2026-10-06）：
        // - 自动提交写：**不失效**。route_operation 内部的写路径（insert/delete/
        //   update/upsert 主路径）已逐行调 record_write 记账，下次 probe 时增量
        //   兑现（替代全表重建）。此处只对「没走主路径记账的写形态」兜底。
        // - 显式事务（transaction_id 存在）：写缓冲在 OCC 工作集，行值与主路径
        //   不同步——mark_dirty 兜底（COMMIT 后由 txn_lifecycle 的既有失效接管）。
        // - dry_run/explain 不落盘，不失效（原语义保留）。
        // - 失败的写（response 是 error）：主路径可能已记了部分账——mark_dirty
        //   兜底清掉，宁重建不用半账。
        let is_txn = req.transaction_id().is_some();
        let is_err = response.status == "error";
        if super::is_write_op(&req.operation)
            && !req.dry_run.unwrap_or(false)
            && !req.explain.unwrap_or(false)
            && (is_txn || is_err)
        {
            self.sql_indexes.mark_dirty(&req.table);
        }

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
    pub(crate) fn record_on_access(&self, req: &DsqpRequest, result: &PksResult<DsqpResponse>) {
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
    pub(crate) fn record_metrics(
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

    /// PITR 时间旅行 Select：WAL 回放到 `as_of` LSN，返回该时刻表状态。
    ///
    /// 不走当前态 scan、不取表读锁、不合并 OCC 工作集（历史快照与未提交写语义冲突——
    /// PITR 读的是"已落盘的过去"，工作集是"未落盘的现在"）。WHERE 过滤在此显式做
    /// （存储层 `pitr_scan_as_of` 返回全量行不过滤），后处理（排序/投影/分页）复用
    /// [`super::select::DsqpExecutor::post_process_select`]，保证与普通 Select 输出一致。
    pub(crate) fn execute_pitr_select(
        &self,
        req: &DsqpRequest,
        lsn: u64,
    ) -> PksResult<DsqpResponse> {
        let rows = self.storage.pitr_scan_as_of(&req.table, lsn)?;
        let filters = self.extract_table_filters(&req.filters, &req.table)?;
        let rows = if filters.is_empty() {
            rows
        } else {
            crate::storage::pks_backend::utils::filter::filter_rows(rows, &filters)
        };
        self.post_process_select(rows, req, true)
    }

    /// plan64：文件快照 AS OF Select（commit_ts 轴）——`TIMESTAMP AS OF <watermark>`
    /// 的执行分支。`PaxBackend::scan_table_as_of` 重建代际基线 + 热区戳过滤
    /// 增量；WHERE 过滤/后处理与 PITR 分支同构（保证输出形态一致）。
    /// 非 PaxBackend 存储或时点早于首代 → 显式报错（拒绝降级为当前态全表扫）。
    pub(crate) fn execute_snapshot_as_of_select(
        &self,
        req: &DsqpRequest,
        ts: u64,
    ) -> PksResult<DsqpResponse> {
        let rows = self.storage.as_any().downcast_ref::<
            crate::storage::pax_backend::PaxBackend,
        >()
        .ok_or_else(|| {
            crate::error::PksError::InvalidOperation(
                "TIMESTAMP AS OF (snapshot generation axis) requires a PaxBackend storage".into(),
            )
        })?
        .scan_table_as_of(&req.table, ts)?;
        let filters = self.extract_table_filters(&req.filters, &req.table)?;
        let rows = if filters.is_empty() {
            rows
        } else {
            crate::storage::pks_backend::utils::filter::filter_rows(rows, &filters)
        };
        self.post_process_select(rows, req, true)
    }
}
