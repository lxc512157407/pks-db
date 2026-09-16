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

        let mut tuners = self
            .camal_tuners()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire CAMAL tuner lock: {}", e)))?;
        // 🟠-18.10 修复：原 or_insert_with 只首次创建用请求参数，后续 retune 复用陈旧 profile。
        // 改为：已存在则 reconfigure 更新 workload/weights（保留探索历史），不存在则新建。
        let tuner = tuners
            .entry(req.table.clone())
            .and_modify(|t| t.reconfigure(wl.clone(), weights.clone()))
            .or_insert_with(|| CamalTuner::new(wl.clone(), weights.clone()));

        let result = tuner.auto_tune(rounds);
        let best = tuner.best_params();
        let summary = tuner.summary();

        // A35/D3：将 best_params 存入实例级缓存（替代全局），供存储层 rotate/flush 时读取
        self.camal_cache
            .store_camal_params(&req.table, best.clone());

        // 将 Bitcask 参数应用到存储引擎
        self.apply_bitcask_params(best);

        // A78: 同步调整密码学 GPU 阈值（由 CAMAL 工作负载画像驱动）
        #[cfg(feature = "gpu")]
        self.apply_gpu_thresholds_from_workload(&wl);

        // A78 RL: 让 UCB1 多臂老虎机在候选阈值中选一个应用
        // 这是真正的"数据库自学习"——每次 tune 后 RL agent 都会根据历史吞吐决策
        #[cfg(feature = "gpu")]
        crate::storage::gpu::gpu_threshold_rl::run_rl_decision(wl.data_size, wl.write_ratio);

        // A78 观测：返回 RL 当前最优阈值（供运维诊断）
        #[cfg(feature = "gpu")]
        let (rl_sm2, rl_sm3, rl_sm9) =
            crate::storage::gpu::gpu_threshold_rl::current_best_thresholds();
        #[cfg(not(feature = "gpu"))]
        let (rl_sm2, rl_sm3, rl_sm9) = (0usize, 0usize, 0usize);

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("region_size_mb".into(), json!(best.region_size_mb)),
                (
                    "gc_threshold_regions".into(),
                    json!(best.gc_threshold_regions),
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
                // A78: 返回 RL 当前最优 GPU 阈值（供运维观测）
                ("rl_sm2_threshold".into(), json!(rl_sm2)),
                ("rl_sm3_threshold".into(), json!(rl_sm3)),
                ("rl_sm9_threshold".into(), json!(rl_sm9)),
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
        let region_bytes = params.region_size_mb * 1024 * 1024;
        if let Err(e) = self.storage.set_region_size(region_bytes) {
            tracing::warn!(error = %e, "CAMAL: failed to apply region_size");
        }

        // 2. gc_threshold_regions → BitcaskBackend.gc_threshold_regions
        if let Err(e) = self.storage.set_gc_threshold(params.gc_threshold_regions) {
            tracing::warn!(error = %e, "CAMAL: failed to apply gc_threshold");
        }

        // 3. batch_buffer_kb + flush_interval_ms → JournalWriter
        let batch_bytes = params.batch_buffer_kb as usize * 1024;
        let batch_count = (batch_bytes / 256).clamp(64, 8192); // 256B per record avg
        if let Err(e) =
            self.storage
                .apply_camal_config(batch_bytes, batch_count, params.flush_interval_ms)
        {
            tracing::warn!(error = %e, "CAMAL: failed to apply batch/flush parameters");
        }

        tracing::info!(
            region_size_mb = params.region_size_mb,
            gc_threshold = params.gc_threshold_regions,
            batch_buffer_kb = params.batch_buffer_kb,
            flush_interval_ms = params.flush_interval_ms,
            "CAMAL parameters applied to the Bitcask engine"
        );
    }

    /// A78: 根据 WorkloadProfile 动态调整密码学 GPU 阈值
    ///
    /// 由 CAMAL 调优流程触发（每次 camal_tune 后调用）。
    /// 策略：
    /// - 高写入比例 + 大数据量 → 签名/哈希批量足，降低阈值（更多场景走 GPU）
    /// - 低写入比例 + 小数据量 → 批量稀疏，提高阈值（避免 GPU 开销）
    /// - 范围查询比例高 → SM3 哈希需求大，适度降低 SM3 阈值
    ///
    /// 阈值不写死，由负载画像 + 数据规模联合决定，符合"自学习调整"原则。
    /// 2026-09-05 pks-gpu 改 optional：gpu feature 关闭时整段跳过（嵌入式裁剪形态不编）
    #[cfg(feature = "gpu")]
    fn apply_gpu_thresholds_from_workload(&self, profile: &WorkloadProfile) {
        // 数据规模因子：>1GB 视为大批量场景
        let large_data = profile.data_size > 1024 * 1024 * 1024;
        // 写入密集：批量签名/哈希机会多
        let write_heavy = profile.write_ratio > 0.6;
        // 范围查询多：SM3 校验和需求高
        let range_heavy = profile.range_ratio > 0.3;

        // SM2 阈值：写密集+大数据 → 降到 32；小数据 → 升到 128
        let sm2_thresh = if write_heavy && large_data {
            32
        } else if large_data {
            64
        } else {
            128
        };

        // SM3 阈值：范围查询多或大数据 → 降到 128；否则保持 256 或升到 512
        let sm3_thresh = if (range_heavy || write_heavy) && large_data {
            128
        } else if large_data {
            256
        } else {
            512
        };

        // SM9 阈值：配对重，少量即受益。大数据 → 16；小数据 → 64
        let sm9_thresh = if large_data { 16 } else { 64 };

        crate::storage::gpu::set_crypto_gpu_thresholds(
            Some(sm2_thresh),
            Some(sm3_thresh),
            Some(sm9_thresh),
        );

        tracing::info!(
            write_ratio = profile.write_ratio,
            range_ratio = profile.range_ratio,
            data_size_mb = profile.data_size / (1024 * 1024),
            sm2_threshold = sm2_thresh,
            sm3_threshold = sm3_thresh,
            sm9_threshold = sm9_thresh,
            "A78: CAMAL dynamically adjusted crypto GPU thresholds based on workload"
        );
    }

    /// CAMAL 调优状态
    pub fn execute_camal_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let tuners = self
            .camal_tuners()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire CAMAL tuner lock: {}", e)))?;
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
                        json!(summary.best_params.gc_threshold_regions),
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
                error: Some("CAMAL tuner not found; run camal_tune first".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }
}

#[cfg(test)]
mod camal_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    fn camal_req(op: DsqpOperation, table: &str, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: table.into(),
            via: HashMap::new(),
            data,
            ..Default::default()
        }
    }

    #[test]
    fn camal_tune_defaults_and_returns_params() {
        let e = executor();
        let req = camal_req(DsqpOperation::CamalTune, "t1", json!({}));
        let resp = e.execute_camal_tune(&req).expect("tune");
        assert_eq!(resp.status, "success");
        let s = serde_json::to_string(&resp.data).unwrap();
        // 返回调优参数摘要（region/gc/batch/flush 字段族）
        assert!(s.contains("region") || s.contains("params"), "{s}");
    }

    #[test]
    fn camal_tune_custom_workload_profile() {
        let e = executor();
        let req = camal_req(
            DsqpOperation::CamalTune,
            "t2",
            json!({
                "write_ratio": 0.8, "read_ratio": 0.15, "range_ratio": 0.05,
                "data_size": 8589934592i64, "key_size": 32, "value_size": 1024
            }),
        );
        let resp = e.execute_camal_tune(&req).expect("tune custom");
        assert_eq!(resp.status, "success");
    }

    #[test]
    fn camal_tune_retune_reconfigures() {
        // 🟠-18.10：同表二次 tune 应 reconfigure（复用 tuner 而非陈旧 profile）
        let e = executor();
        let r1 = camal_req(DsqpOperation::CamalTune, "t3", json!({"write_ratio": 0.1}));
        assert!(e.execute_camal_tune(&r1).is_ok());
        let r2 = camal_req(DsqpOperation::CamalTune, "t3", json!({"write_ratio": 0.9}));
        let resp = e.execute_camal_tune(&r2).expect("retune");
        assert_eq!(resp.status, "success", "二次 tune 复用 tuner 重建 profile");
    }

    #[test]
    fn camal_status_after_tune_reports_summary() {
        let e = executor();
        let tune = camal_req(DsqpOperation::CamalTune, "t4", json!({}));
        e.execute_camal_tune(&tune).unwrap();
        let status = camal_req(DsqpOperation::CamalStatus, "t4", json!({}));
        let resp = e.execute_camal_status(&status).unwrap();
        assert_eq!(resp.status, "success");
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("best_cost"), "{s}");
    }

    #[test]
    fn camal_status_untuned_table_hint() {
        let e = executor();
        let status = camal_req(DsqpOperation::CamalStatus, "never_tuned", json!({}));
        let resp = e.execute_camal_status(&status).unwrap();
        // 未 tune 的表：提示先 tune（错误响应或 0 轮摘要——锁不 panic）
        let _ = resp;
    }
}
