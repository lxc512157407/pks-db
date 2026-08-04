//! DSQP 管理操作 — metrics 查询
//!
//! 职责：将 DsqpExecutor 实例级的 PksMetrics 快照序列化为 DsqpResponse。
//!
//! 设计说明：
//! - 仅读不写：metrics 由 execute() 埋点自动累积，此操作只导出快照
//! - 无副作用：可安全高频调用，不影响计数器
//! - Tier 1 范围：仅 query_count/error_count/latency；直方图/百分位属 Tier 2

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行 metrics 查询，返回实例级计数器快照
    pub fn execute_metrics(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let snap = self.metrics.snapshot();
        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("query_count".into(), Value::from(snap.query_count));
        row.insert("error_count".into(), Value::from(snap.error_count));
        row.insert(
            "total_latency_us".into(),
            Value::from(snap.total_latency_us),
        );
        row.insert("avg_latency_us".into(), Value::from(snap.avg_latency_us()));
        Ok(DsqpResponse {
            status: "ok".into(),
            data: vec![row],
            total: Some(1),
            operation: "metrics".into(),
            table: String::new(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
