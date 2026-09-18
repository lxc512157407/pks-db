//! gate.rs 确认流补缺单元测试（plan41.1 P0 批次I：L2 挑战-响应全分支清偿）。
//!
//! gate_route_tests 已盖 observe/enforce 首发面；本文件钉死确认重放面：
//! TOCTOU 超容差拦截 + 容差内放行 + 双消费拒绝 + 跨主体不泄露 + 缺 why
//! 重放拒绝 + L3 审批三分支（record-only 放行 / verify 缺凭据拒 /
//! verify 合法工单放行）。

use super::{GateOutcome, GateRequest, IntentGate};
use crate::intent_gate::approval::ApprovalTicket;
use crate::intent_gate::policy::{ApprovalMode, GovernanceMode, IntentPolicy};
use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpErrorCode, DsqpRequest, RequestMeta};
use serde_json::json;

const LABEL: &str = "bulk_delete";

/// 构造带 meta 的 'static 请求（leak 可接受——测试进程短命，同 gate_route_tests 手法）
fn req(
    op: DsqpOperation,
    table: &str,
    why: Option<&str>,
    token: Option<&str>,
    approval: Option<serde_json::Value>,
) -> GateRequest<'static> {
    let r: &'static DsqpRequest = Box::leak(Box::new(DsqpRequest {
        operation: op,
        table: table.into(),
        filters: json!({"id": 1}).as_object().unwrap().clone().into_iter().collect(),
        meta: Some(RequestMeta {
            why: why.map(String::from),
            note: None,
            confirm_token: token.map(String::from),
            approval,
        }),
        ..Default::default()
    }));
    GateRequest {
        req: r,
        subject: "alice".into(),
        destructive: true,
        estimated_rows: 100,
        audit: None,
    }
}

fn enforce_policy() -> IntentPolicy {
    IntentPolicy {
        intent_labels: vec![LABEL.into()],
        governance_mode: GovernanceMode::Enforce,
        ..Default::default()
    }
}

fn pending_token(outcome: GateOutcome) -> String {
    match outcome {
        GateOutcome::Pending { token, .. } => token,
        other => panic!("应 Pending"),
    }
}

#[test]
fn toctou_exceeded_invalidates_token() {
    let gate = IntentGate::new();
    let policy = enforce_policy();
    // 首发：估算 100 行 → pending
    let token = pending_token(gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy)));
    // 重放：现场估算涨到 1000 行（远超 10%+1 容差）→ 指纹用快照行数（100）
    // 消费成功，但 recheck(100, 1000) Exceeded → 拒 + token 已作废
    let replay = req(DsqpOperation::Delete, "orders", Some(LABEL), Some(&token), None);
    let replay_big = GateRequest { estimated_rows: 1000, ..replay };
    match gate.check(&replay_big, Some(&policy)) {
        GateOutcome::Reject { code, message } => {
            assert_eq!(code, DsqpErrorCode::ConfirmInvalid);
            assert!(message.contains("impact grew"), "{message}");
        }
        other => panic!("TOCTOU 超容差必须拒"),
    }
    // token 已作废：正常重放也拒（一次性消费 + 显式失效双保险）
    let again = req(DsqpOperation::Delete, "orders", Some(LABEL), Some(&token), None);
    assert!(matches!(gate.check(&again, Some(&policy)), GateOutcome::Reject { .. }));
}

#[test]
fn toctou_within_tolerance_passes() {
    let gate = IntentGate::new();
    let policy = enforce_policy();
    let token = pending_token(gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy)));
    // 现场估算 105（快照 100：delta 5 ≤ max(ceil(10), 1)）→ 放行
    let replay = req(DsqpOperation::Delete, "orders", Some(LABEL), Some(&token), None);
    let replay_slight = GateRequest { estimated_rows: 105, ..replay };
    assert!(matches!(gate.check(&replay_slight, Some(&policy)), GateOutcome::Pass { .. }));
}

#[test]
fn replay_without_why_rejected() {
    let gate = IntentGate::new();
    let policy = enforce_policy();
    let token = pending_token(gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy)));
    // 重放丢 why → 明确报错（不得吞成指纹不匹配）
    let replay = req(DsqpOperation::Delete, "orders", None, Some(&token), None);
    match gate.check(&replay, Some(&policy)) {
        GateOutcome::Reject { code, message } => {
            assert_eq!(code, DsqpErrorCode::MetaWhyRequired);
            assert!(message.contains("meta.why"), "{message}");
        }
        other => panic!("重放缺 why 应拒"),
    }
}

#[test]
fn double_consume_rejected_one_time() {
    let gate = IntentGate::new();
    let policy = enforce_policy();
    let token = pending_token(gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy)));
    let first = req(DsqpOperation::Delete, "orders", Some(LABEL), Some(&token), None);
    assert!(matches!(gate.check(&first, Some(&policy)), GateOutcome::Pass { .. }));
    let second = req(DsqpOperation::Delete, "orders", Some(LABEL), Some(&token), None);
    match gate.check(&second, Some(&policy)) {
        GateOutcome::Reject { code, message } => {
            assert_eq!(code, DsqpErrorCode::ConfirmInvalid);
            assert!(message.contains("already consumed"), "{message}");
        }
        other => panic!("一次性消费：二次重放应拒"),
    }
}

#[test]
fn cross_subject_replay_hides_existence() {
    let gate = IntentGate::new();
    let policy = enforce_policy();
    let token = pending_token(gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy)));
    // bob 携带 alice 的 token → 跨主体按不存在口径回复（ADR-039 否决清单）
    let mut bob = req(DsqpOperation::Delete, "orders", Some(LABEL), Some(&token), None);
    bob.subject = "bob".into();
    match gate.check(&bob, Some(&policy)) {
        GateOutcome::Reject { message, .. } => {
            assert!(message.contains("not found"), "{message}");
        }
        other => panic!("跨主体重放应拒"),
    }
}

// ===== L3 审批三分支 =====

#[test]
fn approval_record_only_missing_still_pends() {
    let gate = IntentGate::new();
    let policy = IntentPolicy {
        intent_labels: vec![LABEL.into()],
        governance_mode: GovernanceMode::Enforce,
        approval_required: true,
        approval_mode: ApprovalMode::RecordOnly,
        ..Default::default()
    };
    // record-only：缺凭据不拦截（Missing → 继续 → Pending）
    let outcome = gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy));
    assert!(matches!(outcome, GateOutcome::Pending { .. }), "record-only 缺凭据仍 Pending");
}

#[test]
fn approval_verify_missing_credential_rejected() {
    let gate = IntentGate::new();
    let policy = IntentPolicy {
        intent_labels: vec![LABEL.into()],
        governance_mode: GovernanceMode::Enforce,
        approval_required: true,
        approval_mode: ApprovalMode::Verify,
        ..Default::default()
    };
    match gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, None), Some(&policy)) {
        GateOutcome::Reject { code, message } => {
            assert_eq!(code, DsqpErrorCode::ApprovalRequired);
            assert!(message.contains("approval required"), "{message}");
        }
        other => panic!("verify 档缺凭据必须拒"),
    }
}

#[test]
fn approval_verify_valid_ticket_pends() {
    let gate = IntentGate::new();
    let policy = IntentPolicy {
        intent_labels: vec![LABEL.into()],
        governance_mode: GovernanceMode::Enforce,
        approval_required: true,
        approval_mode: ApprovalMode::Verify,
        ..Default::default()
    };
    // admin 预注册工单（五维全放行形态）
    gate.ticket_verifier().upsert(crate::intent_gate::approval::ApprovalTicket {
        ticket_id: "AP-77".into(),
        token: "tok9".into(),
        allowed_why: Some(LABEL.into()),
        max_rows: 0,
        subject: Some("alice".into()),
    });
    let outcome = gate.check(
        &req(DsqpOperation::Delete, "orders", Some(LABEL), None, Some(json!({"ticket_id": "AP-77", "token": "tok9"}))),
        Some(&policy),
    );
    assert!(matches!(outcome, GateOutcome::Pending { .. }), "合法工单 → Pending");
    // 工单一次性：重发（无 token）→ 工单已消费 → Rejected
    match gate.check(&req(DsqpOperation::Delete, "orders", Some(LABEL), None, Some(json!({"ticket_id": "AP-77", "token": "tok9"}))), Some(&policy)) {
        GateOutcome::Reject { message, .. } => assert!(message.contains("not found"), "{message}"),
        other => panic!("工单一次性消费后应拒"),
    }
}
