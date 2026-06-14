//! CAMAL 自动调优模块
//!
//! 职责：
//! 1. CamalTune：自动调优 LSM-Tree 参数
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

        let mut tuners = super::super::CAMAL_TUNERS.write().map_err(|e| PksError::Internal(format!("获取 CAMAL 调优器锁失败: {}", e)))?;
        let tuner = tuners
            .entry(req.table.clone())
            .or_insert_with(|| CamalTuner::new(wl, weights));

        let result = tuner.auto_tune(rounds);
        let best = tuner.best_params();
        let summary = tuner.summary();

        // Bitcask 引擎暂无运行时参数更新 API，将调优建议记录到日志供运维参考
        tracing::info!(
            table = %req.table,
            size_ratio = best.size_ratio,
            compaction_style = ?best.compaction_style,
            memtable_size_mb = best.memtable_size / (1024 * 1024),
            block_size_kb = best.block_size / 1024,
            bloom_bits = best.bloom_bits_per_key,
            improvement_pct = format!("{:.1}", result.improvement_pct),
            configs_explored = summary.configs_explored,
            "CAMAL 调优建议（需手动应用到存储引擎）"
        );

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("size_ratio".into(), json!(best.size_ratio)),
                ("compaction_style".into(), json!(best.compaction_style.to_string())),
                ("memtable_size_mb".into(), json!(best.memtable_size / (1024 * 1024))),
                ("block_size_kb".into(), json!(best.block_size / 1024)),
                ("bloom_bits_per_key".into(), json!(best.bloom_bits_per_key)),
                ("improvement_pct".into(), json!(format!("{:.1}%", result.improvement_pct))),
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

    /// CAMAL 调优状态
    pub fn execute_camal_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let tuners = super::super::CAMAL_TUNERS.read().map_err(|e| PksError::Internal(format!("获取 CAMAL 调优器锁失败: {}", e)))?;
        if let Some(tuner) = tuners.get(&req.table) {
            let summary = tuner.summary();
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("rounds".into(), json!(summary.rounds)),
                    ("configs_explored".into(), json!(summary.configs_explored)),
                    ("best_cost".into(), json!(format!("{:.4}", summary.best_cost))),
                    ("best_size_ratio".into(), json!(summary.best_params.size_ratio)),
                    ("best_compaction".into(), json!(summary.best_params.compaction_style.to_string())),
                    ("best_memtable_mb".into(), json!(summary.best_params.memtable_size / (1024 * 1024))),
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
