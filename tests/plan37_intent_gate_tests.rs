//! Plan37 S1 意图闸门单测（根 tests/，plan34「测试归位」方向；
//! 绕开 pks-executor lib-test 内部文件的 pre-existing 断链——见
//! docs/reports/s1_pre_existing_failure_ledger.md）。

use pks_common::protocol_types::request::{DsqpRequest, RequestMeta};
use pks_common::protocol_types::{DsqpErrorCode, DsqpOperation};
use pks_common::protocol_types::response::DsqpResponse;
use pks_db::executor::intent_gate::approval::{
    ApprovalCheck, ApprovalOutcome, ApprovalVerifier, RecordOnlyVerifier,
};
use pks_db::executor::intent_gate::impact::{recheck, Impact, RecheckVerdict, TocTouTolerance};
use pks_db::executor::intent_gate::policy::{GovernanceMode, IntentPolicy};
use pks_db::executor::intent_gate::tokens::{
    operation_fingerprint, ConsumeResult, ConfirmTokenRegistry, TokenRejectReason,
};
use pks_db::executor::intent_gate::{GateOutcome, GateRequest, IntentGate};

// ── tokens.rs：指纹绑定 / 原子 TAS / 主体作用域 / TTL ─────────────

#[test]
fn token_issue_consume_one_shot() {
    let reg = ConfirmTokenRegistry::new(60, 100);
    let (token, exp) = reg.issue("alice", "fp1", serde_json::json!({"estimated_rows": 10}));
    assert!(token.starts_with("ctk_"));
    assert!(exp > 0);
    assert_eq!(reg.consume(&token, "alice", "fp1"), ConsumeResult::Consumed);
    assert_eq!(
        reg.consume(&token, "alice", "fp1"),
        ConsumeResult::Rejected(TokenRejectReason::AlreadyConsumed)
    );
}

#[test]
fn token_fingerprint_and_subject_isolation() {
    let reg = ConfirmTokenRegistry::new(60, 100);
    let (token, _) = reg.issue("alice", "fp-A", serde_json::json!({}));
    assert_eq!(
        reg.consume(&token, "alice", "fp-B"),
        ConsumeResult::Rejected(TokenRejectReason::FingerprintMismatch)
    );
    // 跨主体 = 不存在语义（不烧原主体 token）
    assert_eq!(
        reg.consume(&token, "bob", "fp-A"),
        ConsumeResult::Rejected(TokenRejectReason::CrossSubject)
    );
    assert!(reg.impact_snapshot(&token, "bob").is_none());
    assert_eq!(reg.consume(&token, "alice", "fp-A"), ConsumeResult::Consumed);
    // 未知 token
    assert_eq!(
        reg.consume("ctk_ghost", "alice", "x"),
        ConsumeResult::Rejected(TokenRejectReason::Unknown)
    );
}

#[test]
fn token_ttl_expiry() {
    let reg = ConfirmTokenRegistry::new(1, 100);
    let (token, _) = reg.issue("alice", "fp", serde_json::json!({}));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(
        reg.consume(&token, "alice", "fp"),
        ConsumeResult::Rejected(TokenRejectReason::Expired)
    );
}

#[test]
fn token_atomic_concurrent_exactly_one_winner() {
    let reg = std::sync::Arc::new(ConfirmTokenRegistry::new(60, 100));
    let (token, _) = reg.issue("alice", "fp", serde_json::json!({}));
    let winners = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let reg = std::sync::Arc::clone(&reg);
            let winners = std::sync::Arc::clone(&winners);
            let token = token.clone();
            std::thread::spawn(move || {
                if reg.consume(&token, "alice", "fp") == ConsumeResult::Consumed {
                    winners.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(winners.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn fingerprint_canonical_key_order_insensitive_values_bound() {
    let a = serde_json::json!({"b": 1, "a": 2});
    let b = serde_json::json!({"a": 2, "b": 1});
    assert_eq!(
        operation_fingerprint("delete", "t", &a, Some("why"), 5, 1000),
        operation_fingerprint("delete", "t", &b, Some("why"), 5, 1000),
        "key order must not affect fingerprint"
    );
    let c = serde_json::json!({"a": 3, "b": 1});
    assert_ne!(operation_fingerprint("delete", "t", &a, Some("why"), 5, 1000),
               operation_fingerprint("delete", "t", &c, Some("why"), 5, 1000));
    assert_ne!(operation_fingerprint("delete", "t", &a, Some("why"), 5, 1000),
               operation_fingerprint("delete", "t", &a, Some("other"), 5, 1000));
    assert_ne!(operation_fingerprint("delete", "t", &a, Some("why"), 5, 1000),
               operation_fingerprint("delete", "t", &a, Some("why"), 6, 1000));
}

// ── approval.rs：record-only 双态 ─────────────────────────────────

#[test]
fn approval_record_only_semantics() {
    let v = RecordOnlyVerifier;
    let cred = serde_json::json!({"ticket": "OPS-1"});
    let check = ApprovalCheck {
        consumer_subject: "alice",
        credential: Some(&cred),
        estimated_rows: 5,
        why: Some("cleanup"),
    };
    assert_eq!(v.verify(&check), ApprovalOutcome::Approved);
    let missing = ApprovalCheck {
        consumer_subject: "alice",
        credential: None,
        estimated_rows: 5,
        why: None,
    };
    assert_eq!(v.verify(&missing), ApprovalOutcome::Missing);
    let bad = serde_json::json!("scalar");
    let check = ApprovalCheck {
        consumer_subject: "alice",
        credential: Some(&bad),
        estimated_rows: 5,
        why: None,
    };
    assert!(matches!(v.verify(&check), ApprovalOutcome::Rejected(_)));
}

// ── policy.rs：serde 往返 / 标签过期 / 档位匹配 ───────────────────

#[test]
fn policy_serde_defaults_and_roundtrip() {
    let p = IntentPolicy::default();
    assert_eq!(p.governance_mode, GovernanceMode::Observe);
    assert_eq!(p.label_cap, 20);
    let back: IntentPolicy =
        serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    assert_eq!(back.governance_mode, GovernanceMode::Observe);

    let enforce = IntentPolicy {
        intent_labels: vec!["migration_cleanup".into()],
        governance_mode: GovernanceMode::Enforce,
        approval_required: true,
        row_threshold: 100,
        ..Default::default()
    };
    let back: IntentPolicy =
        serde_json::from_value(serde_json::to_value(&enforce).unwrap()).unwrap();
    assert_eq!(back.intent_labels, vec!["migration_cleanup".to_string()]);
    assert!(back.approval_required);
    assert_eq!(back.row_threshold, 100);
}

#[test]
fn policy_label_expiry_and_matching() {
    let now = 1_000_000u64;
    let mut p = IntentPolicy {
        intent_labels: vec!["perm".into(), "temp".into()],
        governance_mode: GovernanceMode::Enforce,
        ..Default::default()
    };
    p.label_expires.insert("temp".into(), now - 1);
    assert_eq!(p.effective_labels(now), vec!["perm".to_string()]);
    assert!(p.matches(Some("perm"), now));
    assert!(!p.matches(Some("temp"), now), "expired label must not match");
    assert!(!p.matches(None, now));
}

// ── impact.rs：TOCTOU 三分支 ─────────────────────────────────────

#[test]
fn impact_recheck_three_branches() {
    let tol = TocTouTolerance::default();
    assert_eq!(recheck(100, 90, &tol), RecheckVerdict::Within);
    assert_eq!(recheck(100, 108, &tol), RecheckVerdict::WithinTolerance);
    assert_eq!(recheck(0, 1, &tol), RecheckVerdict::WithinTolerance);
    assert_eq!(recheck(0, 2, &tol), RecheckVerdict::Exceeded);
    assert_eq!(recheck(100, 111, &tol), RecheckVerdict::Exceeded);
}

#[test]
fn impact_json_shape() {
    let imp = Impact {
        table: "t1".into(),
        estimated_rows: 42,
        reversibility: "irreversible",
        delete_mode: false,
    };
    let v = imp.to_json();
    assert_eq!(v["estimated_rows"], 42);
    assert_eq!(v["reversibility"], "irreversible");
}

// ── gate.rs：三层编排 + ADR-039 挑战-响应 ─────────────────────────

fn gate_req<'a>(
    req: &'a DsqpRequest,
    subject: &str,
    destructive: bool,
    rows: u64,
) -> GateRequest<'a> {
    GateRequest {
        req,
        subject: subject.to_string(),
        destructive,
        estimated_rows: rows,
        audit: None,
    }
}

fn destructive_delete(table: &str) -> DsqpRequest {
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Delete;
    req.table = table.into();
    req
}

#[test]
fn gate_non_destructive_passes_without_why() {
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    let g = gate_req(&req, "a", false, 0);
    match IntentGate::new().check(&g, None) {
        GateOutcome::Pass { intent_match_result } => assert_eq!(intent_match_result, "matched"),
        _ => panic!("non-destructive must pass"),
    }
}

#[test]
fn gate_destructive_missing_why_rejected() {
    let req = destructive_delete("t");
    let g = gate_req(&req, "a", true, 10);
    match IntentGate::new().check(&g, None) {
        GateOutcome::Reject { code, .. } => {
            assert_eq!(code, DsqpErrorCode::MetaWhyRequired)
        }
        _ => panic!("must reject"),
    }
}

#[test]
fn gate_enforce_mismatch_rejects_observe_pends() {
    let mut req = destructive_delete("t");
    req.meta = Some(RequestMeta {
        why: Some("unknown_label".into()),
        ..Default::default()
    });
    let policy = IntentPolicy {
        intent_labels: vec!["migration_cleanup".into()],
        governance_mode: GovernanceMode::Enforce,
        ..Default::default()
    };
    let g = gate_req(&req, "a", true, 10);
    match IntentGate::new().check(&g, Some(&policy)) {
        GateOutcome::Reject { code, .. } => assert_eq!(code, DsqpErrorCode::IntentMismatch),
        _ => panic!("enforce mismatch must reject"),
    }
    let mut observe = policy.clone();
    observe.governance_mode = GovernanceMode::Observe;
    match IntentGate::new().check(&g, Some(&observe)) {
        GateOutcome::Pending { impact, .. } => {
            assert_eq!(impact.estimated_rows, 10);
            assert!(impact.delete_mode);
        }
        _ => panic!("observe must pend"),
    }
    // D8：无策略表 = observe 档
    assert!(matches!(
        IntentGate::new().check(&g, None),
        GateOutcome::Pending { .. }
    ));
}

#[test]
fn gate_challenge_response_roundtrip_why_swap_and_cross_subject() {
    let gate = IntentGate::new();
    let mut req = destructive_delete("t");
    req.meta = Some(RequestMeta {
        why: Some("cleanup".into()),
        ..Default::default()
    });
    let g = gate_req(&req, "alice", true, 10);
    let GateOutcome::Pending {
        token, expires_at_unix, ..
    } = gate.check(&g, None)
    else {
        panic!("must pend");
    };
    assert!(expires_at_unix > 0);

    // 同 why 同形重放 → Pass（ADR-039：带 confirm_token 重放，触发 verify_confirmation）
    req.meta = Some(RequestMeta {
        why: Some("cleanup".into()),
        confirm_token: Some(token.clone()),
        ..Default::default()
    });
    assert!(matches!(
        gate.check(&gate_req(&req, "alice", true, 10), None),
        GateOutcome::Pass { .. }
    ));

    // 换 why → ConfirmInvalid（指纹含 why，ADR-039；保留同一 token 触发指纹 mismatch）
    let mut swapped = req.clone();
    swapped.meta = Some(RequestMeta {
        why: Some("other_intent".into()),
        confirm_token: Some(token.clone()),
        ..Default::default()
    });
    match gate.check(&gate_req(&swapped, "alice", true, 10), None) {
        GateOutcome::Reject { code, .. } => assert_eq!(code, DsqpErrorCode::ConfirmInvalid),
        _ => panic!("why swap must reject"),
    }

    // 跨主体重放 → ConfirmInvalid（不泄露存在性）
    match gate.check(&gate_req(&req, "bob", true, 10), None) {
        GateOutcome::Reject { code, message, .. } => {
            assert_eq!(code, DsqpErrorCode::ConfirmInvalid);
            assert!(message.contains("not found"), "{message}");
        }
        _ => panic!("cross-subject must reject"),
    }
}

#[test]
fn gate_replay_without_why_clear_error() {
    let mut req = destructive_delete("t");
    req.meta = Some(RequestMeta {
        confirm_token: Some("ctk_x".into()),
        ..Default::default()
    });
    match IntentGate::new().check(&gate_req(&req, "a", true, 10), None) {
        GateOutcome::Reject { code, .. } => assert_eq!(code, DsqpErrorCode::MetaWhyRequired),
        _ => panic!("replay without why must reject"),
    }
}

// ── response.rs：pending_confirmation 载体形状 ────────────────────

#[test]
fn response_pending_confirmation_shape() {
    let resp = DsqpResponse::pending_confirmation(
        "delete",
        "t",
        serde_json::json!({"estimated_rows": 10, "reversibility": "reversible"}),
        "ctk_abc".into(),
        "2026-08-26T12:00:00Z".into(),
    );
    assert_eq!(resp.status, "pending_confirmation");
    assert_eq!(resp.confirm_token.as_deref(), Some("ctk_abc"));
    assert!(resp.impact.is_some());
    assert!(resp.expires_at.is_some());
    assert_eq!(resp.retryable, Some(false));
    // wire：None 字段不序列化（skip_serializing_if）
    let v = serde_json::to_value(&DsqpResponse::ok_empty("select", "t")).unwrap();
    assert!(v.get("impact").is_none());
    assert!(v.get("confirm_token").is_none());
    assert!(v.get("expires_at").is_none());
}

// ── v1.6 S4 验收：JSON wire 零变化 + Arrow 往返 ─────────────────────

/// 验证 DsqpResponse 默认序列化不含 v1.6 新增字段（wire 零变化）。
#[test]
fn s4_json_wire_zero_change() {
    let v = serde_json::to_value(&DsqpResponse::ok_empty("select", "t")).unwrap();
    // v1.6 新增字段仅在显式设置时出现
    assert!(v.get("response_format").is_none(), "response_format 应 skip_serializing_if");
    assert!(v.get("data_arrow").is_none(), "data_arrow 应 skip_serializing_if");
    assert!(v.get("impact").is_none());
    assert!(v.get("confirm_token").is_none());
    // 原有字段不变
    assert_eq!(v.get("status").and_then(|s| s.as_str()), Some("success"));
    assert_eq!(v.get("operation").and_then(|s| s.as_str()), Some("select"));
}
