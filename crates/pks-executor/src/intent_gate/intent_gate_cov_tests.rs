//! intent_gate 补缺单元测试（plan41.1 P0 批次F：approval RecordOnly 档 +
//! 静态工单 admin 面 + tokens 指纹/规范化纯函数）。
//!
//! approval.rs 既有 verify 全生命周期测试（五维拒绝 + ADR-039），本文件只补
//! 其余公开面：RecordOnlyVerifier 三分支、StaticTicketVerifier admin 只读/
//! 撤销面、operation_fingerprint 绑定成分、canonicalize 键排序。

use super::approval::{
    ApprovalCheck, ApprovalOutcome, ApprovalTicket, ApprovalVerifier, RecordOnlyVerifier,
    StaticTicketVerifier,
};
use super::tokens::{canonicalize, operation_fingerprint, ConfirmTokenRegistry, DEFAULT_TOKEN_TTL_SECS};
use serde_json::{json, Value};

fn check<'a>(
    subject: &'a str,
    cred: Option<&'a Value>,
    rows: u64,
    why: Option<&'a str>,
) -> ApprovalCheck<'a> {
    ApprovalCheck {
        consumer_subject: subject,
        credential: cred,
        estimated_rows: rows,
        why,
    }
}

// ===== RecordOnlyVerifier（默认档）=====

#[test]
fn record_only_three_branches() {
    let v = RecordOnlyVerifier;
    // 缺凭据 → Missing
    assert_eq!(v.verify(&check("a", None, 0, None)), ApprovalOutcome::Missing);
    // 非空对象 → Approved（record-only 不验证工单状态）
    let cred = json!({"ticket": "AP-1", "note": "口头批准"});
    assert_eq!(
        v.verify(&check("a", Some(&cred), 0, None)),
        ApprovalOutcome::Approved
    );
    // 非对象 / 空对象 → Rejected
    let not_obj = json!("ticket AP-1 approved by boss");
    assert!(matches!(
        v.verify(&check("a", Some(&not_obj), 0, None)),
        ApprovalOutcome::Rejected(_)
    ));
    let empty = json!({});
    assert!(matches!(
        v.verify(&check("a", Some(&empty), 0, None)),
        ApprovalOutcome::Rejected(_)
    ));
}

// ===== StaticTicketVerifier admin 面 =====

#[test]
fn ticket_verifier_admin_surface() {
    let v = StaticTicketVerifier::new();
    assert!(v.is_empty());
    assert_eq!(v.len(), 0);

    v.upsert(ApprovalTicket {
        ticket_id: "AP-100".into(),
        token: "t1".into(),
        allowed_why: None,
        max_rows: 0,
        subject: None,
    });
    v.upsert(ApprovalTicket {
        ticket_id: "AP-200".into(),
        token: "t2".into(),
        allowed_why: None,
        max_rows: 0,
        subject: None,
    });
    assert_eq!(v.len(), 2);
    let mut ids = v.ticket_ids();
    ids.sort();
    assert_eq!(ids, vec!["AP-100", "AP-200"], "枚举不回显 token");

    // upsert 覆盖语义（同 ticket_id 覆盖旧凭据）
    v.upsert(ApprovalTicket {
        ticket_id: "AP-100".into(),
        token: "t1-new".into(),
        allowed_why: None,
        max_rows: 0,
        subject: None,
    });
    assert_eq!(v.len(), 2, "覆盖不增条目");
    let new_cred = json!({"ticket_id": "AP-100", "token": "t1-new"});
    assert_eq!(
        v.verify(&check("a", Some(&new_cred), 0, None)),
        ApprovalOutcome::Approved,
        "覆盖后新 token 生效"
    );
    assert_eq!(v.len(), 1, "一次性消费即移除（AP-100 已被合法消费）");

    // revoke：撤销后 verify 拒（不存在/已消费同拒防枚举）
    assert!(v.revoke("AP-200"));
    assert!(!v.revoke("AP-200"), "重复撤销 false");
    assert_eq!(v.len(), 0);
    let gone = json!({"ticket_id": "AP-200", "token": "t2"});
    assert!(matches!(
        v.verify(&check("a", Some(&gone), 0, None)),
        ApprovalOutcome::Rejected(_)
    ));
}

// ===== operation_fingerprint / canonicalize =====

#[test]
fn fingerprint_stable_and_binding() {
    let payload = json!({"filters": {"id": 1}, "b": 2});
    let f1 = operation_fingerprint("delete", "orders", &payload, Some("cleanup"), 10, 1700000000);
    let f2 = operation_fingerprint("delete", "orders", &payload, Some("cleanup"), 10, 1700000000);
    assert_eq!(f1, f2, "同成分指纹稳定（重放重算依赖）");
    assert_eq!(f1.len(), 64, "SHA-256 hex");
    // 任一成分变化 → 指纹变化（含 meta.why 原值——ADR-039）
    assert_ne!(
        f1,
        operation_fingerprint("delete", "orders", &payload, Some("other"), 10, 1700000000)
    );
    assert_ne!(
        f1,
        operation_fingerprint("delete", "orders", &payload, Some("cleanup"), 11, 1700000000)
    );
    assert_ne!(
        f1,
        operation_fingerprint("delete", "orders", &payload, Some("cleanup"), 10, 1700000001)
    );
    assert_ne!(
        f1,
        operation_fingerprint("drop", "orders", &payload, Some("cleanup"), 10, 1700000000)
    );
    // meta_why None 与 Some 不同
    assert_ne!(
        f1,
        operation_fingerprint("delete", "orders", &payload, None, 10, 1700000000)
    );
}

#[test]
fn canonicalize_sorts_keys_recursively() {
    let v = json!({"b": 1, "a": {"d": 4, "c": [2, 1, {"z": 1, "y": 2}]}});
    let c = canonicalize(&v);
    let s = serde_json::to_string(&c).unwrap();
    // 递归键序：外层 a<b；内层 c<d；数组内对象 y<z；数组本身保序
    assert_eq!(
        s,
        r#"{"a":{"c":[2,1,{"y":2,"z":1}],"d":4},"b":1}"#,
        "键递归排序、数组保序: {s}"
    );
    // 规范化幂等
    assert_eq!(canonicalize(&c), c);
    // 标量透传
    assert_eq!(canonicalize(&json!(42)), json!(42));
}

// ===== token 仓常量 =====

#[test]
fn default_ttl_is_spec_recommended() {
    assert_eq!(DEFAULT_TOKEN_TTL_SECS, 300, "spec §10.3.16 RECOMMENDED 5min");
    let r = ConfirmTokenRegistry::default();
    assert_eq!(r.ttl_secs(), 300);
}
