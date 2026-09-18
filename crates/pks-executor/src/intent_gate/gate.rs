//! 意图闸门三层编排（DSQP v1.6 §10.3.16，plan37 S1）。
//!
//! L1 标签匹配（策略档位 observe/enforce）→ L2 影响预计算
//! （pending_confirmation + confirm_token 挑战）→ L3 审批。
//! ADR-039 全量：指纹含 meta.why / 原子消费 / 主体作用域 / token 生命周期审计。

use serde_json::{json, Value};

use crate::protocol::DsqpRequest;
use crate::protocol::audit_log::AuditInput;

use super::approval::{ApprovalCheck, ApprovalOutcome, ApprovalVerifier, RecordOnlyVerifier};
use super::impact::Impact;
use super::policy::{GovernanceMode, IntentPolicy};
use super::tokens::{
    ConfirmTokenRegistry, ConsumeResult, TokenRejectReason, ANONYMOUS_SUBJECT,
    operation_fingerprint,
};

/// 闸门判定输出。
pub enum GateOutcome {
    /// 放行（含审计上下文：L1 结果写入审计 extend）。
    Pass {
        /// matched | observed | blocked（blocked 时不可能是 Pass）
        intent_match_result: &'static str,
    },
    /// L2 挑战：返回 pending_confirmation 响应所需全部材料。
    Pending {
        impact: Impact,
        token: String,
        expires_at_unix: u64,
    },
    /// 拦截。
    Reject {
        code: crate::protocol::DsqpErrorCode,
        message: String,
    },
}

/// 请求侧闸门输入（由 dispatch 组装；principal 从 task-local 取）。
pub struct GateRequest<'a> {
    pub req: &'a DsqpRequest,
    /// 认证主体（principal.id；无认证 = 常量退化）。
    pub subject: String,
    /// 毁灭性判定结果（D4：机制判定在 dispatch 侧做完传入）。
    pub destructive: bool,
    /// 影响估算（L2 材料；destructive 时必有）。
    pub estimated_rows: u64,
    /// 审计回调（token 生命周期事件 + 意图结果；S4 接 AuditLogManager，
    /// S1 阶段先落 tracing 日志占位——接口先立，避免 S4 返工改签名）。
    pub audit: Option<&'a dyn Fn(AuditEvent)>,
}

/// 闸门侧审计事件（S1 → tracing；S4 转 AuditLogManager.extend）。
pub struct AuditEvent {
    pub kind: &'static str,
    pub subject: String,
    pub table: String,
    pub detail: Value,
}

/// 意图闸门（策略 + token 仓 + 审批器三件套的编排器）。
pub struct IntentGate {
    tokens: ConfirmTokenRegistry,
    verifier: Box<dyn ApprovalVerifier>,
    /// verify 档工单仓（与 record-only verifier 并行持有；策略
    /// `approval_mode = "verify"` 时生效）。
    ticket_verifier: std::sync::Arc<super::approval::StaticTicketVerifier>,
}

impl Default for IntentGate {
    fn default() -> Self {
        Self::new()
    }
}

impl IntentGate {
    pub fn new() -> Self {
        Self {
            tokens: ConfirmTokenRegistry::default(),
            verifier: Box::new(RecordOnlyVerifier),
            ticket_verifier: std::sync::Arc::new(
                super::approval::StaticTicketVerifier::new(),
            ),
        }
    }

    pub fn with_verifier(mut self, v: Box<dyn ApprovalVerifier>) -> Self {
        self.verifier = v;
        self
    }

    /// verify 档工单仓访问（admin 工单动作管理面：upsert/revoke/枚举）。
    pub fn ticket_verifier(&self) -> &std::sync::Arc<super::approval::StaticTicketVerifier> {
        &self.ticket_verifier
    }

    /// token TTL（幂等 pending 缓存对齐用）。
    pub fn token_ttl_secs(&self) -> u64 {
        self.tokens.ttl_secs()
    }

    /// 三层编排。
    ///
    /// `policy: Option<&IntentPolicy>` = 表策略（None = 无策略表 → D8 observe 语义）。
    pub fn check(&self, g: &GateRequest<'_>, policy: Option<&IntentPolicy>) -> GateOutcome {
        let meta_why = g.req.meta.as_ref().and_then(|m| m.why.as_deref());
        let confirm_token = g
            .req
            .meta
            .as_ref()
            .and_then(|m| m.confirm_token.as_deref());

        // ── 确认重放优先（L2 第二跳）：带 token 的请求不走 L1/L2 判定，
        //    直接验 token（指纹含 why/估算行数 → 语义上 L1 已在首发时通过）。
        if let Some(token) = confirm_token {
            return self.verify_confirmation(g, token, meta_why);
        }

        // ── L1 标签匹配（仅毁灭性操作；非毁灭直接 Pass——闸门零成本）。
        if !g.destructive {
            return GateOutcome::Pass {
                intent_match_result: "matched",
            };
        }

        // 毁灭性操作缺 why → META_WHY_REQUIRED（对 observe/enforce 一致：
        // why 是进入闸门的最小声明，档位只改「标签不匹配」的处置）
        let Some(why) = meta_why else {
            return GateOutcome::Reject {
                code: crate::protocol::DsqpErrorCode::MetaWhyRequired,
                message: format!(
                    "destructive operation '{}' on table '{}' requires meta.why (intent label); \
                     resend with meta.why declared",
                    g.req.operation, g.req.table
                ),
            };
        };
        // 标签格式校验（`^[a-z][a-z0-9_]*$`，v1.6 §10.3.16）：非法标签同码拒绝
        // ——格式是声明的一部分，防止自由文本混进策略匹配面。
        if !crate::protocol::is_valid_why_label(why) {
            return GateOutcome::Reject {
                code: crate::protocol::DsqpErrorCode::MetaWhyRequired,
                message: format!(
                    "meta.why '{why}' is not a valid intent label \
                     (expected ^[a-z][a-z0-9_]*$); resend with a lowercase snake_case label"
                ),
            };
        }

        let (mode, matched) = match policy {
            Some(p) => {
                let now = unix_now();
                (p.governance_mode, p.matches(Some(why), now))
            }
            None => (GovernanceMode::Observe, false), // D8：无策略 = observe
        };

        if !matched && mode == GovernanceMode::Enforce {
            self.audit(g, "blocked", json!({"why": why}));
            return GateOutcome::Reject {
                code: crate::protocol::DsqpErrorCode::IntentMismatch,
                message: format!(
                    "intent label '{why}' is not in the enforced policy of table '{}'; \
                     contact admin to grant or adjust the label",
                    g.req.table
                ),
            };
        }

        // ── L2 影响预计算 → pending 挑战（首发必走；行为变更 #1/#2/#3 的核心）。
        let impact = Impact {
            table: g.req.table.clone(),
            estimated_rows: g.estimated_rows,
            reversibility: reversibility_of(g),
            delete_mode: is_unfiltered_delete(g),
        };
        let fingerprint = self.fingerprint_at(g, why, g.estimated_rows, unix_now());
        let (token, expires_at) = self.tokens.issue(&g.subject, &fingerprint, impact.to_json());
        self.audit(
            g,
            "token_issued",
            json!({"fingerprint": fingerprint_prefix(&fingerprint), "why": why}),
        );

        // ── L3 审批（策略要求时在 pending 响应前拦截说明；
        //    spec 语义：审批凭据随确认重放提交，此处校验凭据存在性/格式）。
        if policy.is_some_and(|p| p.approval_required) {
            let check = ApprovalCheck {
                consumer_subject: &g.subject,
                credential: g.req.meta.as_ref().and_then(|m| m.approval.as_ref()),
                estimated_rows: g.estimated_rows,
                why: Some(why),
            };
            // 审批档位分派：verify 走工单仓五维校验；record_only 走格式校验
            let verify_mode = policy.is_some_and(|p| {
                p.approval_mode == super::policy::ApprovalMode::Verify
            });
            let outcome = if verify_mode {
                self.ticket_verifier.verify(&check)
            } else {
                self.verifier.verify(&check)
            };
            match outcome {
                ApprovalOutcome::Approved => {}
                // verify 档：缺凭据即拒（工单仓语义——凭证是唯一放行通道）；
                // record-only 档：Missing 时 pending 响应提示带 approval 重发。
                ApprovalOutcome::Missing if verify_mode => {
                    return GateOutcome::Reject {
                        code: crate::protocol::DsqpErrorCode::ApprovalRequired,
                        message: "approval required: meta.approval with \
                                  {ticket_id, token} is required for this table"
                            .into(),
                    };
                }
                ApprovalOutcome::Missing => {}
                ApprovalOutcome::Rejected(reason) => {
                    return GateOutcome::Reject {
                        code: crate::protocol::DsqpErrorCode::ApprovalRequired,
                        message: reason,
                    };
                }
            }
        }

        GateOutcome::Pending {
            impact,
            token,
            expires_at_unix: expires_at,
        }
    }

    /// 确认重放校验（原子消费 + 指纹含 why + 主体作用域）。
    fn verify_confirmation(&self, g: &GateRequest<'_>, token: &str, why: Option<&str>) -> GateOutcome {
        // 重放也必须带 why（指纹绑定原值；缺 why 直接指纹对不上，
        // 但给更明确的错误）
        let Some(why) = why else {
            return GateOutcome::Reject {
                code: crate::protocol::DsqpErrorCode::MetaWhyRequired,
                message: "confirmation replay must keep meta.why identical to the initial request"
                    .into(),
            };
        };
        // 影响快照回源（TOCTOU recheck 基线；同主体才可见）
        let snapshot = self.tokens.impact_snapshot(token, &g.subject);
        let estimated_rows = snapshot
            .as_ref()
            .and_then(|v| v.get("estimated_rows"))
            .and_then(Value::as_u64)
            .unwrap_or(g.estimated_rows);
        // issued_at 用首发时刻重算（token 内记录）——跨秒重放指纹稳定
        let issued_at = self
            .tokens
            .issued_at_unix_of(token, &g.subject)
            .unwrap_or_else(unix_now);
        let fingerprint = self.fingerprint_at(g, why, estimated_rows, issued_at);
        match self.tokens.consume(token, &g.subject, &fingerprint) {
            ConsumeResult::Consumed => {
                self.audit(
                    g,
                    "token_consumed",
                    json!({"fingerprint": fingerprint_prefix(&fingerprint)}),
                );
                // TOCTOU 复核（§10.3.16）：确认重放现场重算的影响行数 vs 首发
                // 快照——超出容差（默认 10% 且至少 1 行）→ 拦截 + 要求重新
                // 确认（token 已消费作废）；容差内放行 + 警告审计。
                // 此前消费后直接 Pass，确认窗口内行数膨胀不设防。
                if let Some(snap) = snapshot.as_ref()
                    && let Some(snap_rows) =
                        snap.get("estimated_rows").and_then(Value::as_u64)
                {
                    let tol = crate::intent_gate::impact::TocTouTolerance::default();
                    match crate::intent_gate::impact::recheck(
                        snap_rows,
                        g.estimated_rows,
                        &tol,
                    ) {
                        crate::intent_gate::impact::RecheckVerdict::Exceeded => {
                            self.audit(
                                g,
                                "token_invalidated",
                                json!({
                                    "reason": "toctou_exceeded",
                                    "snapshot_rows": snap_rows,
                                    "actual_rows": g.estimated_rows,
                                }),
                            );
                            return GateOutcome::Reject {
                                code: crate::protocol::DsqpErrorCode::ConfirmInvalid,
                                message: format!(
                                    "impact grew from {} to {} rows since confirmation \
                                     (beyond tolerance) — token invalidated, \
                                     re-request confirmation",
                                     snap_rows, g.estimated_rows
                                ),
                            };
                        }
                        crate::intent_gate::impact::RecheckVerdict::WithinTolerance => {
                            self.audit(
                                g,
                                "toctou_within_tolerance",
                                json!({
                                    "snapshot_rows": snap_rows,
                                    "actual_rows": g.estimated_rows,
                                }),
                            );
                        }
                        crate::intent_gate::impact::RecheckVerdict::Within => {}
                    }
                }
                GateOutcome::Pass {
                    intent_match_result: "matched",
                }
            }
            ConsumeResult::Rejected(reason) => {
                self.audit(
                    g,
                    "token_invalidated",
                    json!({
                        "reason": reason.as_str(),
                        "fingerprint": fingerprint_prefix(&fingerprint),
                    }),
                );
                let message = match reason {
                    TokenRejectReason::FingerprintMismatch => "confirm_token does not match this request (operation/table/filters/\
                         meta.why/estimated_rows must be identical to the challenged request)".to_string(),
                    TokenRejectReason::AlreadyConsumed => {
                        "confirm_token already consumed (one-time)".to_string()
                    }
                    TokenRejectReason::Expired => "confirm_token expired; re-request confirmation"
                        .to_string(),
                    TokenRejectReason::CrossSubject => {
                        // 不泄露他主体 token 存在性（ADR-039 否决清单同款语义）
                        "confirm_token not found for this subject".to_string()
                    }
                    TokenRejectReason::Unknown => {
                        "confirm_token not found for this subject".to_string()
                    }
                };
                GateOutcome::Reject {
                    code: crate::protocol::DsqpErrorCode::ConfirmInvalid,
                    message,
                }
            }
        }
    }

    /// 操作全值指纹（payload = filters + data + 关键标量字段的合并视图）。
    /// `issued_at`：首发 = 当前时刻；重放 = token 内记录的首发时刻（跨秒稳定）。
    fn fingerprint_at(
        &self,
        g: &GateRequest<'_>,
        why: &str,
        estimated_rows: u64,
        issued_at: u64,
    ) -> String {
        let mut payload = serde_json::Map::new();
        for (k, v) in &g.req.filters {
            payload.insert(k.clone(), v.clone());
        }
        if let Value::Object(map) = &g.req.data {
            for (k, v) in map {
                payload.insert(format!("data.{k}"), v.clone());
            }
        }
        // actuate 类操作的标量参数也入指纹（action/params 全值原则）
        let extras: [(&str, Option<Value>); 2] = [
            ("backup_path", g.req.backup_path.as_deref().map(Value::from)),
            ("action", g.req.via.get("action").cloned().map(Value::String)),
        ];
        for (k, v) in extras.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))) {
            payload.insert(k.to_string(), v);
        }
        operation_fingerprint(
            &g.req.operation.to_string(),
            &g.req.table,
            &Value::Object(payload),
            Some(why),
            estimated_rows,
            issued_at,
        )
    }

    fn audit(&self, g: &GateRequest<'_>, kind: &'static str, detail: Value) {
        if let Some(cb) = g.audit {
            cb(AuditEvent {
                kind,
                subject: g.subject.clone(),
                table: g.req.table.clone(),
                detail,
            });
        } else {
            tracing::debug!(kind, subject = %g.subject, table = %g.req.table, ?detail, "intent_gate");
        }
    }
}

/// 当前主体（task-local principal_ctx 口径；无认证退化为常量——ADR-039。
/// **禁用 extract_agent_id**：这是未验签的自报值，不构成作用域键）。
pub fn current_subject() -> String {
    crate::auth::principal_context::current()
        .map(|p| p.id)
        .unwrap_or_else(|| ANONYMOUS_SUBJECT.to_string())
}

fn reversibility_of(g: &GateRequest<'_>) -> &'static str {
    use crate::protocol::DsqpOperation as Op;
    match g.req.operation {
        Op::Restore | Op::DropTable | Op::DropView => "irreversible",
        // delete 有 WAL/备份回退面；全表删除标 delete_mode
        _ => "reversible",
    }
}

fn is_unfiltered_delete(g: &GateRequest<'_>) -> bool {
    g.req.operation == crate::protocol::DsqpOperation::Delete && g.req.filters.is_empty()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fingerprint_prefix(fp: &str) -> String {
    fp.chars().take(16).collect()
}

// AuditInput 保留位声明：S4 将把 AuditEvent 映射进 AuditInput.extend
// （meta_why / meta_approval / intent_match_result / token 生命周期）。
// 此处只防 S1 引入未用 import。
#[allow(unused_imports)]
use AuditInput as _AuditInputPlaceholder;

// plan41.1 P0 批次I：确认重放全分支（TOCTOU 双臂/双消费/跨主体/缺 why）+
// L3 审批三分支
#[cfg(test)]
#[path = "gate_confirm_cov_tests.rs"]
mod gate_confirm_cov_tests;


#[cfg(test)]
mod gate_route_tests {
    use super::*;
    use crate::protocol::operation::DsqpOperation;

    fn gate_req(op: DsqpOperation, table: &str, meta_why: Option<&str>) -> GateRequest<'static> {
        // 借静态化绕过生命周期：测试内构造 'static 请求（leak 可接受——测试进程短命）
        let req: &'static DsqpRequest = Box::leak(Box::new(DsqpRequest {
            operation: op,
            table: table.into(),
            meta: Some(crate::protocol::RequestMeta {
                why: meta_why.map(String::from),
                ..Default::default()
            }),
            ..Default::default()
        }));
        GateRequest {
            req,
            subject: "admin_root".into(),
            destructive: true,
            estimated_rows: 100,
            audit: None,
        }
    }

    #[test]
    fn non_destructive_passes_zero_cost() {
        let gate = IntentGate::new();
        let mut g = gate_req(DsqpOperation::Delete, "t", None);
        g.destructive = false;
        match gate.check(&g, None) {
            GateOutcome::Pass { .. } => {}
            other => panic!("非毁灭应直通"),
        }
    }

    #[test]
    fn destructive_without_why_rejected() {
        let gate = IntentGate::new();
        let g = gate_req(DsqpOperation::Delete, "t", None);
        match gate.check(&g, None) {
            GateOutcome::Reject { code, .. } => {
                assert_eq!(code, crate::protocol::DsqpErrorCode::MetaWhyRequired);
            }
            other => panic!("缺 why 应拒"),
        }
    }

    #[test]
    fn invalid_label_format_rejected() {
        let gate = IntentGate::new();
        for bad in ["1abc", "Upper", "has-dash"] {
            let g = gate_req(DsqpOperation::Delete, "t", Some(bad));
            match gate.check(&g, None) {
                GateOutcome::Reject { code, .. } => {
                    assert_eq!(code, crate::protocol::DsqpErrorCode::MetaWhyRequired, "{bad}");
                }
                other => {
                    let _ = other;
                    panic!("非法标签 {bad} 应拒");
                }
            }
        }
    }

    #[test]
    fn observe_mode_issues_pending_token() {
        // D8：无策略 = observe 档 → 标签不匹配也走 pending（观察不拦截）
        let gate = IntentGate::new();
        let g = gate_req(DsqpOperation::Delete, "t", Some("ops_purge"));
        match gate.check(&g, None) {
            GateOutcome::Pending { token, impact, .. } => {
                assert!(!token.is_empty(), "签发确认 token");
                assert_eq!(impact.estimated_rows, 100);
                assert_eq!(impact.table, "t");
            }
            other => panic!("observe 档应 pending"),
        }
    }

    #[test]
    fn enforce_mode_mismatched_label_rejected() {
        let gate = IntentGate::new();
        let policy = IntentPolicy {
            intent_labels: vec!["allowed_label".into()],
            governance_mode: GovernanceMode::Enforce,
            ..Default::default()
        };
        let g = gate_req(DsqpOperation::Delete, "t", Some("not_in_policy"));
        match gate.check(&g, Some(&policy)) {
            GateOutcome::Reject { code, message } => {
                assert_eq!(code, crate::protocol::DsqpErrorCode::IntentMismatch);
                assert!(message.contains("not_in_policy"), "{message}");
            }
            other => panic!("enforce 不匹配应拒"),
        }
    }

    #[test]
    fn enforce_mode_matched_label_pends() {
        let gate = IntentGate::new();
        let policy = IntentPolicy {
            intent_labels: vec!["ops_purge".into()],
            governance_mode: GovernanceMode::Enforce,
            ..Default::default()
        };
        let g = gate_req(DsqpOperation::Delete, "t", Some("ops_purge"));
        match gate.check(&g, Some(&policy)) {
            GateOutcome::Pending { .. } => {}
            other => panic!("enforce 匹配标签应进入挑战"),
        }
    }

    #[test]
    fn token_confirmation_roundtrip() {
        // 首发取 token → 同 why 重放放行
        let gate = IntentGate::new();
        let g = gate_req(DsqpOperation::Delete, "t", Some("ops_purge"));
        let GateOutcome::Pending { token, .. } = gate.check(&g, None) else {
            panic!("首发应 pending");
        };
        // 重放请求：带 confirm_token + 同 why
        let req2: &'static DsqpRequest = Box::leak(Box::new(DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "t".into(),
            meta: Some(crate::protocol::RequestMeta {
                why: Some("ops_purge".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..Default::default()
        }));
        let g2 = GateRequest {
            req: req2,
            subject: "admin_root".into(),
            destructive: true,
            estimated_rows: 100,
            audit: None,
        };
        match gate.check(&g2, None) {
            GateOutcome::Pass { .. } => {}
            other => panic!("确认重放应放行"),
        }
    }
}
