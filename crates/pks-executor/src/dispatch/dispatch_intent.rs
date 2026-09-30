use super::*;
impl DsqpExecutor {
    /// Plan37 S1/S2：意图闸门预检（毁灭性写操作进入 L1/L2/L3）。
    ///
    /// - 非写操作直接跳过
    /// - 非毁灭性写操作（有 filter 的 Delete、普通 Insert/Update）直接跳过
    /// - 毁灭集 = §3 D4 机制判定：delete 空 filters / drop_table / drop_view /
    ///   restore，以及 v1.5 危险集沿用（backup / vector_compact / dedup_vector），
    ///   全部走 IntentGate（S2 删除 check_dangerous_confirm 后唯一确认通道）
    pub(crate) fn check_intent_gate(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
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
                tracing::warn!(error = %e, kind = ev.kind, "{}", pks_common::i18n::msg("token lifecycle audit write failed", &[]));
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
            crate::intent_gate::GateOutcome::Pass {
                intent_match_result,
            } => {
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
    pub(crate) fn intent_preflight_internal_chain(
        &self,
        req: &DsqpRequest,
    ) -> PksResult<Option<DsqpResponse>> {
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
                        && policy.as_ref().is_some_and(|p| p.matches(Some(w), now))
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
    pub(crate) fn intent_pass_stamp_for(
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
    pub(crate) fn set_gate_match_result(&self, m: &'static str) {
        crate::intent_gate::stamp::record_gate_match(m);
    }

    /// S4：取出 Pass 判定（take 语义防跨请求残留；None = 非闸门操作）。
    pub(crate) fn take_gate_match_result(&self) -> Option<&'static str> {
        crate::intent_gate::stamp::take_gate_match()
    }
}
