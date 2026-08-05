//! DSQP 管理操作 — metrics 查询
//!
//! 职责：将 DsqpExecutor 实例级的 MonitoringSystem 快照序列化为 DsqpResponse。
//!
//! 设计说明：
//! - 仅读不写：metrics 由 execute() 埋点自动累积，此操作只导出快照
//! - 无副作用：可安全高频调用，不影响计数器
//! - Tier 2 范围：包含百分位延迟（P50/P95/P99）和缓存命中率

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行 metrics 查询，返回实例级监控快照
    pub fn execute_metrics(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let perf = self.metrics.performance_snapshot();
        let cache = self.cache_manager.result_stats();
        let total_cache = cache.total_hits + cache.entries as u64;
        let cache_hit_rate = if total_cache > 0 {
            cache.total_hits as f64 / total_cache as f64
        } else {
            0.0
        };

        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("query_count".into(), Value::from(perf.total_queries));
        row.insert("error_count".into(), Value::from(perf.total_errors));
        row.insert(
            "total_latency_us".into(),
            Value::from(perf.total_latency_us),
        );
        row.insert(
            "avg_latency_us".into(),
            Value::from(
                perf.total_latency_us
                    .checked_div(perf.total_queries)
                    .unwrap_or(0),
            ),
        );
        if let Some((_, p50)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.5) {
            row.insert("p50_latency_us".into(), Value::from(*p50));
        }
        if let Some((_, p95)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.95) {
            row.insert("p95_latency_us".into(), Value::from(*p95));
        }
        if let Some((_, p99)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.99) {
            row.insert("p99_latency_us".into(), Value::from(*p99));
        }
        row.insert("cache_entries".into(), Value::from(cache.entries));
        row.insert("cache_total_hits".into(), Value::from(cache.total_hits));
        row.insert("cache_hit_rate".into(), Value::from(cache_hit_rate));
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
