/// DSQP v1.5 批量事务与交互式事务结构
///
/// DsqpBatchTransaction 用于单次提交的多操作原子事务；
/// DsqpInteractiveTransaction 用于交互式（多轮）事务。
use serde::{Deserialize, Serialize};

use crate::protocol_types::operation::DsqpOperation;
use crate::protocol_types::request::DsqpRequest;

// ========================================================================
// Batch Transactions
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpBatchTransaction {
    #[serde(rename = "transaction")]
    pub operations: Vec<DsqpRequest>,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpInteractiveTransaction {
    pub transaction_id: String,
    pub operation: DsqpOperation,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub batch: Vec<DsqpRequest>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── DsqpBatchTransaction serde 契约 ─────────────────────────

    #[test]
    fn batch_transaction_deserializes_from_transaction_field() {
        // wire 契约：JSON 键名是 "transaction"（rename），非 "operations"
        let json = r#"{
            "transaction": [
                {"operation": "insert", "table": "users", "data": {"id": 1}}
            ],
            "isolation_level": "snapshot",
            "timeout_ms": 5000
        }"#;
        let batch: DsqpBatchTransaction = serde_json::from_str(json).unwrap();
        assert_eq!(batch.operations.len(), 1);
        assert_eq!(batch.operations[0].table, "users");
        assert_eq!(batch.isolation_level.as_deref(), Some("snapshot"));
        assert_eq!(batch.timeout_ms, Some(5000));
    }

    #[test]
    fn batch_transaction_optional_fields_default_to_none() {
        let json = r#"{
            "transaction": [
                {"operation": "select", "table": "t"}
            ]
        }"#;
        let batch: DsqpBatchTransaction = serde_json::from_str(json).unwrap();
        assert_eq!(batch.operations.len(), 1);
        assert!(batch.isolation_level.is_none(), "isolation_level 缺省应为 None");
        assert!(batch.timeout_ms.is_none(), "timeout_ms 缺省应为 None");
    }

    #[test]
    fn batch_transaction_serde_roundtrip() {
        let json = r#"{
            "transaction": [
                {"operation": "insert", "table": "a", "data": {"x": 1}},
                {"operation": "update", "table": "b", "filters": {"id": 7}, "data": {"y": 2}}
            ],
            "timeout_ms": 100
        }"#;
        let batch: DsqpBatchTransaction = serde_json::from_str(json).unwrap();
        let bytes = serde_json::to_vec(&batch).unwrap();
        let back: DsqpBatchTransaction = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.operations.len(), 2);
        assert_eq!(back.timeout_ms, Some(100));
    }

    #[test]
    fn batch_transaction_missing_transaction_field_rejected() {
        assert!(serde_json::from_str::<DsqpBatchTransaction>("{}").is_err());
    }

    // ── DsqpInteractiveTransaction serde 契约 ───────────────────

    #[test]
    fn interactive_transaction_minimal_deserialization() {
        let json = r#"{
            "transaction_id": "txn-42",
            "operation": "insert"
        }"#;
        let txn: DsqpInteractiveTransaction = serde_json::from_str(json).unwrap();
        assert_eq!(txn.transaction_id, "txn-42");
        assert!(txn.isolation_level.is_none());
        assert!(txn.batch.is_empty(), "batch 缺省应为空 vec");
    }

    #[test]
    fn interactive_transaction_with_batch_roundtrip() {
        let json = r#"{
            "transaction_id": "txn-7",
            "operation": "update",
            "isolation_level": "read_committed",
            "batch": [
                {"operation": "update", "table": "cart", "filters": {"uid": 3}, "data": {"n": 1}}
            ]
        }"#;
        let txn: DsqpInteractiveTransaction = serde_json::from_str(json).unwrap();
        assert_eq!(txn.isolation_level.as_deref(), Some("read_committed"));
        assert_eq!(txn.batch.len(), 1);

        let bytes = serde_json::to_vec(&txn).unwrap();
        let back: DsqpInteractiveTransaction = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.transaction_id, "txn-7");
        assert_eq!(back.batch.len(), 1);
        assert_eq!(back.batch[0].table, "cart");
    }

    #[test]
    fn interactive_transaction_missing_required_fields_rejected() {
        // operation 与 transaction_id 均为必填
        assert!(serde_json::from_str::<DsqpInteractiveTransaction>(r#"{"transaction_id":"t"}"#).is_err());
        assert!(serde_json::from_str::<DsqpInteractiveTransaction>(r#"{"operation":"insert"}"#).is_err());
    }
}
