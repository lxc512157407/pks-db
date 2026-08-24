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
