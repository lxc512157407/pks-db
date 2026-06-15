//! CAMAL 自动调优模块
//!
//! 职责：
//! 1. CamalTune：自动调优 Bitcask 引擎参数（region_size / gc_threshold / batch_buffer / flush_interval）
//! 2. CamalStatus：查询调优状态

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::camal_tuner::{CamalTuner, CostWeights, WorkloadProfile};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// CAMAL 自动调优
    pub fn execute_camal_tune(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rounds = req.tune_rounds.unwrap_or(3);

        let wl = WorkloadProfile {
            write_ratio: req
                .data
                .get("write_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.5),
            read_ratio: req
                .data
                .get("read_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.4),
            range_ratio: req
                .data
                .get("range_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.1),
            data_size: req
                .data
                .get("data_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(1024 * 1024 * 1024),
            key_size: req
                .data
                .get("key_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(16) as u32,
            value_size: req
                .data
                .get("value_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(256) as u32,
            update_frequency: req
                .data
                .get("update_frequency")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.2),
        };

        let weights = CostWeights {
            write_weight: req
                .data
                .get("write_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0),
            read_weight: req
                .data
                .get("read_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0),
            space_weight: req
                .data
                .get("space_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.3),
        };

        let mut tuners = super::super::CAMAL_TUNERS
            .write()
            .map_err(|e| PksError::Internal(format!("获取 CAMAL 调优器锁失败: {}", e)))?;
        let tuner = tuners
            .entry(req.table.clone())
            .or_insert_with(|| CamalTuner::new(wl, weights));

        let result = tuner.auto_tune(rounds);
        let best = tuner.best_params();
        let summary = tuner.summary();

        // A35 修复：将 best_params 存入全局缓存，供存储层在 rotate/flush 时读取
        crate::storage::camal_tuner::store_camal_params(&req.table, best.clone());

        // 将 Bitcask 参数应用到存储引擎
        self.apply_bitcask_params(best);

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("region_size_mb".into(), json!(best.region_size_mb)),
                (
                    "gc_sealed_threshold".into(),
                    json!(best.gc_sealed_threshold),
                ),
                ("batch_buffer_kb".into(), json!(best.batch_buffer_kb)),
                ("flush_interval_ms".into(), json!(best.flush_interval_ms)),
                (
                    "improvement_pct".into(),
                    json!(format!("{:.1}%", result.improvement_pct)),
                ),
                ("reason".into(), json!(result.reason)),
                ("configs_explored".into(), json!(summary.configs_explored)),
                ("rounds".into(), json!(summary.rounds)),
            ])],
            total: Some(1),
            operation: "camal_tune".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 将 CAMAL 调优参数应用到 Bitcask 引擎
    fn apply_bitcask_params(&self, params: &crate::storage::camal_tuner::BitcaskParams) {
        // 1. region_size → RegionManager.max_region_bytes
        let region_bytes = params.region_size_mb as u64 * 1024 * 1024;
        if let Err(e) = self.storage.set_region_size(region_bytes) {
            tracing::warn!(error = %e, "CAMAL: region_size 应用失败");
        }

        // 2. gc_sealed_threshold → BitcaskBackend.gc_sealed_threshold
        if let Err(e) = self
            .storage
            .set_gc_threshold(params.gc_sealed_threshold as usize)
        {
            tracing::warn!(error = %e, "CAMAL: gc_threshold 应用失败");
        }

        // 3. batch_buffer_kb + flush_interval_ms → JournalWriter
        let batch_bytes = params.batch_buffer_kb as usize * 1024;
        let batch_count = (batch_bytes / 256).clamp(64, 8192); // 256B per record avg
        if let Err(e) = self.storage.apply_camal_config(
            batch_bytes,
            batch_count,
            params.flush_interval_ms as u64,
        ) {
            tracing::warn!(error = %e, "CAMAL: batch/flush 参数应用失败");
        }

        tracing::info!(
            region_size_mb = params.region_size_mb,
            gc_threshold = params.gc_sealed_threshold,
            batch_buffer_kb = params.batch_buffer_kb,
            flush_interval_ms = params.flush_interval_ms,
            "CAMAL 参数已应用到 Bitcask 引擎"
        );
    }

    /// CAMAL 调优状态
    pub fn execute_camal_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let tuners = super::super::CAMAL_TUNERS
            .read()
            .map_err(|e| PksError::Internal(format!("获取 CAMAL 调优器锁失败: {}", e)))?;
        if let Some(tuner) = tuners.get(&req.table) {
            let summary = tuner.summary();
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("rounds".into(), json!(summary.rounds)),
                    ("configs_explored".into(), json!(summary.configs_explored)),
                    (
                        "best_cost".into(),
                        json!(format!("{:.4}", summary.best_cost)),
                    ),
                    (
                        "best_region_mb".into(),
                        json!(summary.best_params.region_size_mb),
                    ),
                    (
                        "best_gc_threshold".into(),
                        json!(summary.best_params.gc_sealed_threshold),
                    ),
                    (
                        "best_batch_kb".into(),
                        json!(summary.best_params.batch_buffer_kb),
                    ),
                    (
                        "best_flush_ms".into(),
                        json!(summary.best_params.flush_interval_ms),
                    ),
                ])],
                total: Some(1),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: Some("CAMAL 调优器不存在，请先执行 camal_tune".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }
}
