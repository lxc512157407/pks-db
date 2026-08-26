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

