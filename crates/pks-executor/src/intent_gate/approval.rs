//! L3 审批档（DSQP v1.6 §10.3.16，plan37 S1）。
//!
//! 双档：record-only（默认，格式校验 + 审计留痕）/ verify（可选，
//! `ApprovalVerifier` 抽象接口：校验状态 + 授权范围 + 行数上限 + 一次性消费）。
//! ADR-039：校验输入含消费主体——他人已批工单跨主体消费必拒，
//! 消费记录按主体作用域隔离并入审计链。

use serde_json::Value;

/// 审批校验输入。
pub struct ApprovalCheck<'a> {
    /// 消费主体（principal.id；谁在拿这张工单执行操作）。
    pub consumer_subject: &'a str,
    /// `meta.approval` 原值（对象；record-only 档只做格式校验）。
    pub credential: Option<&'a Value>,
    /// 操作影响行数（verify 档校验行数上限）。
    pub estimated_rows: u64,
    /// 操作意图标签（verify 档可校验授权范围是否覆盖该意图）。
    pub why: Option<&'a str>,
}

/// 审批校验结果。
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalOutcome {
    /// 通过（record-only 留痕 / verify 校验过）。
    Approved,
    /// 缺审批凭据（表策略要求 approval 时 `meta.approval` 缺失/非对象）。
    Missing,
    /// 凭据无效（verify 档：状态/范围/行数上限/跨主体消费被拒）。
    Rejected(String),
}

/// 审批器抽象（spec §10.3.16 审批双档；标准只定接口语义，
/// 不规定工单系统对接方式）。
pub trait ApprovalVerifier: Send + Sync {
    fn verify(&self, check: &ApprovalCheck<'_>) -> ApprovalOutcome;
}

/// 默认档：record-only。格式校验（对象 + 可读）+ 不验证工单状态。
pub struct RecordOnlyVerifier;

impl ApprovalVerifier for RecordOnlyVerifier {
    fn verify(&self, check: &ApprovalCheck<'_>) -> ApprovalOutcome {
        match check.credential {
            None => ApprovalOutcome::Missing,
            Some(Value::Object(map)) if !map.is_empty() => ApprovalOutcome::Approved,
            Some(_) => ApprovalOutcome::Rejected(
                "meta.approval must be a non-empty object".into(),
            ),
        }
    }
}

// ── verify 档：静态凭据审批器（v1.6 补全——spec 审批双档的 verify 实现）──

/// 静态凭据条目（admin `set_approval_credential` 动作写入）。
///
/// 凭据形状（`meta.approval` 对象）：
/// ```json
/// {"ticket_id": "AP-001", "token": "<随机凭据>"}
/// ```
/// 工单面（tick_id → 状态/授权意图/行数上限/指定消费人）由审批器持有，
/// 客户端只带 ticket_id + token（token 即"工单被批准"的持有证明）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ApprovalTicket {
    /// 工单号（凭据匹配键）。
    pub ticket_id: String,
    /// 工单持有 token（与凭据 token 严格相等才通过）。
    pub token: String,
    /// 授权意图标签（None = 不限意图；Some 则必须覆盖 check.why）。
    pub allowed_why: Option<String>,
    /// 行数上限（0 = 不限）。
    pub max_rows: u64,
    /// 指定消费主体（None = 任何主体；Some 则跨主体消费必拒——ADR-039）。
    pub subject: Option<String>,
}

/// verify 档实现：静态工单仓（内存 DashMap；一次性消费 = verify 成功即移除）。
///
/// 五维校验：token 相等 / 状态（存在即 approved，不存在 = 已消费或不存在
/// 同拒防枚举）/ 授权范围 / 行数上限 / 跨主体。生产对接外部工单系统时
/// 实现同 trait 替换（标准只定接口语义）。
pub struct StaticTicketVerifier {
    tickets: dashmap::DashMap<String, ApprovalTicket>,
}

impl StaticTicketVerifier {
    pub fn new() -> Self {
        Self {
            tickets: dashmap::DashMap::new(),
        }
    }

    /// 注册/覆盖工单（admin 动作路径调用）。
    pub fn upsert(&self, t: ApprovalTicket) {
        self.tickets.insert(t.ticket_id.clone(), t);
    }

    /// 撤销工单。
    pub fn revoke(&self, ticket_id: &str) -> bool {
        self.tickets.remove(ticket_id).is_some()
    }

    /// 在册工单数（admin 面只读）。
    pub fn len(&self) -> usize {
        self.tickets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }

    /// 枚举在册工单 ID（admin list 面；不回显 token）。
    pub fn ticket_ids(&self) -> Vec<String> {
        self.tickets.iter().map(|e| e.key().clone()).collect()
    }
}

impl Default for StaticTicketVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalVerifier for StaticTicketVerifier {
    fn verify(&self, check: &ApprovalCheck<'_>) -> ApprovalOutcome {
        // 凭据形状校验（与 record-only 同格式要求）：
        // None = 未提供 → Missing；提供了但非对象 → Rejected（此前误归 Missing，
        // 与 RecordOnlyVerifier 同分支语义不一致——f1b04f2c 引入时的笔误）
        let cred = match check.credential {
            None => return ApprovalOutcome::Missing,
            Some(v) => v,
        };
        let Value::Object(map) = cred else {
            return ApprovalOutcome::Rejected(
                "meta.approval must be a non-empty object".into(),
            );
        };
        let ticket_id = map.get("ticket_id").and_then(|v| v.as_str());
        let token = map.get("token").and_then(|v| v.as_str());
        let (Some(ticket_id), Some(token)) = (ticket_id, token) else {
            return ApprovalOutcome::Rejected(
                "meta.approval must contain {ticket_id, token} (string fields)".into(),
            );
        };
        // 工单存在性 + token 相等——**先查后验，全部通过才消费**：
        // 拒绝路径（跨主体/token 不符/意图不符）不得移除工单——此前 remove
        // 在校验前执行，他人一次失败尝试就把属主的工单烧掉了（ADR-039 语义破坏）
        let Some(t) = self.tickets.get(ticket_id).map(|e| e.value().clone()) else {
            return ApprovalOutcome::Rejected(format!(
                "approval ticket '{ticket_id}' not found or already consumed"
            ));
        };
        if t.token != token {
            return ApprovalOutcome::Rejected(format!(
                "approval ticket '{ticket_id}' token mismatch"
            ));
        }
        // ADR-039：他人已批工单跨主体消费必拒（不消费工单——属主仍可使用）
        if let Some(allowed_sub) = &t.subject
            && allowed_sub != check.consumer_subject
        {
            return ApprovalOutcome::Rejected(format!(
                "approval ticket '{ticket_id}' is bound to subject '{allowed_sub}', \
                 not consumable by '{}'",
                check.consumer_subject
            ));
        }
        // 授权范围：工单限定意图时必须覆盖本次 why
        if let Some(allowed_why) = &t.allowed_why
            && check.why != Some(allowed_why.as_str())
        {
            return ApprovalOutcome::Rejected(format!(
                "approval ticket '{ticket_id}' authorizes intent '{allowed_why}' only, \
                 not '{:?}'",
                check.why
            ));
        }
        // 行数上限
        if t.max_rows > 0 && check.estimated_rows > t.max_rows {
            return ApprovalOutcome::Rejected(format!(
                "approval ticket '{ticket_id}' caps at {} rows, operation estimates {}",
                t.max_rows, check.estimated_rows
            ));
        }
        // 全部校验通过 → 原子一次性消费（并发恰一成功）
        if self.tickets.remove(ticket_id).is_none() {
            return ApprovalOutcome::Rejected(format!(
                "approval ticket '{ticket_id}' already consumed (concurrent)"
            ));
        }
        ApprovalOutcome::Approved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn verify_full_lifecycle() {
        let v = StaticTicketVerifier::new();
        v.upsert(ApprovalTicket {
            ticket_id: "AP-001".into(),
            token: "tok9".into(),
            allowed_why: Some("data_migration".into()),
            max_rows: 100,
            subject: Some("alice".into()),
        });

        // 缺凭据 → Missing
        assert_eq!(v.verify(&check("alice", None, 10, Some("data_migration"))), ApprovalOutcome::Missing);
        // 非法形状 → Rejected
        let bad = json!("not-object");
        assert!(matches!(v.verify(&check("alice", Some(&bad), 10, None)), ApprovalOutcome::Rejected(_)));
        // token 错 → Rejected（工单被消费——take 语义已移除，重放同拒）
        let wrong = json!({"ticket_id": "AP-001", "token": "wrong"});
        assert!(matches!(v.verify(&check("alice", Some(&wrong), 10, None)), ApprovalOutcome::Rejected(_)));
        // ADR-039 修复后的消费语义：上一轮是 token 错（拒绝路径），工单**不消费**
        //（"先查后验，全部通过才消费"）——正确凭据此刻应 Approved；
        // 消费后重放才 Rejected（一次性消费实证移到本断言内闭环）
        let good = json!({"ticket_id": "AP-001", "token": "tok9"});
        assert_eq!(
            v.verify(&check("alice", Some(&good), 10, Some("data_migration"))),
            ApprovalOutcome::Approved,
            "拒绝路径不烧工单（ADR-039）"
        );
        // 全通过才消费：AP-001 已被上一轮合法消费 → 重放拒
        assert!(matches!(v.verify(&check("alice", Some(&good), 10, Some("data_migration"))), ApprovalOutcome::Rejected(_)));

        // 重注工单走全维校验
        v.upsert(ApprovalTicket {
            ticket_id: "AP-002".into(),
            token: "tok2".into(),
            allowed_why: Some("data_migration".into()),
            max_rows: 50,
            subject: Some("alice".into()),
        });
        // 跨主体拒
        let good2 = json!({"ticket_id": "AP-002", "token": "tok2"});
        assert!(matches!(v.verify(&check("bob", Some(&good2), 10, Some("data_migration"))), ApprovalOutcome::Rejected(_)));
        // 意图不覆盖拒（重注）
        v.upsert(ApprovalTicket {
            ticket_id: "AP-003".into(),
            token: "tok3".into(),
            allowed_why: Some("data_migration".into()),
            max_rows: 0,
            subject: None,
        });
        let good3 = json!({"ticket_id": "AP-003", "token": "tok3"});
        assert!(matches!(v.verify(&check("bob", Some(&good3), 10, Some("other_intent"))), ApprovalOutcome::Rejected(_)));
        // 行数超限拒（重注）
        v.upsert(ApprovalTicket {
            ticket_id: "AP-004".into(),
            token: "tok4".into(),
            allowed_why: None,
            max_rows: 5,
            subject: None,
        });
        let good4 = json!({"ticket_id": "AP-004", "token": "tok4"});
        assert!(matches!(v.verify(&check("bob", Some(&good4), 100, None)), ApprovalOutcome::Rejected(_)));
        // 全维通过（重注）
        v.upsert(ApprovalTicket {
            ticket_id: "AP-005".into(),
            token: "tok5".into(),
            allowed_why: None,
            max_rows: 0,
            subject: None,
        });
        let good5 = json!({"ticket_id": "AP-005", "token": "tok5"});
        assert_eq!(v.verify(&check("anyone", Some(&good5), 0, None)), ApprovalOutcome::Approved);
        // 已消费重放拒
        assert!(matches!(v.verify(&check("anyone", Some(&good5), 0, None)), ApprovalOutcome::Rejected(_)));
    }
}

