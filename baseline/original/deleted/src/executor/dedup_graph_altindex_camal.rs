/// 鏉傞」鎿嶄綔妯″潡 - 鍘婚噸銆佸浘鎵╁睍銆丄LT-Index銆丆AMAL 璋冧紭
///
/// 鑱岃矗锛?/// 1. DedupCheck/DedupFind锛氭枃鏈幓閲?/// 2. GraphQueryDegree/GraphTopNodes锛氬浘娴佹墿灞曟搷浣?/// 3. AltIndexBuild/Lookup/Stats锛氭浛浠ｇ储寮?/// 4. CamalTune/CamalStatus锛氳嚜鍔ㄨ皟浼?
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::alt_index::AltIndexConfig;
use crate::storage::camal_tuner::{CamalTuner, CostWeights, WorkloadProfile};
use crate::storage::graph_stream as gs;
use crate::storage::text_dedup::{self as dedup, TextDedupIndex};
use crate::storage::text_dedup::OphConfig;
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 鍘婚噸妫€鏌?    pub fn execute_dedup_check(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req
            .query_text
            .as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .or_else(|| req.data.get("text").and_then(|v| v.as_str()))
            .ok_or_else(|| {
                PksError::ValidationError("dedup_check 闇€瑕?query_text 鎴?data.content".into())
            })?;

        let threshold = req.dedup_threshold.unwrap_or(0.8);
        let config = OphConfig {
            threshold,
            ..OphConfig::default()
        };

        let mut indexes = super::DEDUP_INDEXES.write().map_err(|e| PksError::Internal(format!("鑾峰彇鍘婚噸绱㈠紩閿佸け璐? {}", e)))?;
        let index = indexes
            .entry(req.table.clone())
            .or_insert_with(|| TextDedupIndex::new(config));
        let (doc_id, is_duplicate, duplicate_of) = index.insert(text);

        let result = dedup::build_dedup_check_response(&req.table, doc_id, is_duplicate, duplicate_of);
        let map: HashMap<String, serde_json::Value> =
            serde_json::from_value(result).unwrap_or_else(|_| HashMap::new());

        Ok(DsqpResponse {
            data: vec![map],
            total: Some(1),
            operation: "dedup_check".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍘婚噸鏌ユ壘
    pub fn execute_dedup_find(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req
            .query_text
            .as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .ok_or_else(|| {
                PksError::ValidationError("dedup_find 闇€瑕?query_text 鎴?data.content".into())
            })?;

        let threshold = req.dedup_threshold.unwrap_or(0.7);
        let top_k = req.top_k.unwrap_or(10);

        let indexes = super::DEDUP_INDEXES.read().map_err(|e| PksError::Internal(format!("鑾峰彇鍘婚噸绱㈠紩閿佸け璐? {}", e)))?;
        if let Some(index) = indexes.get(&req.table) {
            let results = index.find_near_duplicates(text, threshold, top_k);
            let result = dedup::build_dedup_find_response(&req.table, &results);
            let map: HashMap<String, serde_json::Value> =
                serde_json::from_value(result).unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![HashMap::from([("count".into(), json!(0))])],
                total: Some(0),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        }
    }

    /// 鍥捐妭鐐瑰害鏁版煡璇?    pub fn execute_graph_query_degree(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let node = req
            .node
            .as_deref()
            .or_else(|| req.data.get("node").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_degree 闇€瑕?node".into()))?;

        let indexes = super::GRAPH_INDEXES.read().map_err(|e| PksError::Internal(format!("鑾峰彇鍥剧储寮曢攣澶辫触: {}", e)))?;
        if let Some(index) = indexes.get(&req.table) {
            let result = index.query_degree(node);
            let resp = gs::build_degree_query_response(&req.table, &result);
            let map: HashMap<String, serde_json::Value> =
                serde_json::from_value(resp).unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "graph_query_degree".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_query_degree".into(),
                table: req.table.clone(),
                error: Some("鍥炬祦绱㈠紩涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// Top-K 鑺傜偣鏌ヨ
    pub fn execute_graph_top_nodes(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let top_k = req.top_k.unwrap_or(10);
        let indexes = super::GRAPH_INDEXES.read().map_err(|e| PksError::Internal(format!("鑾峰彇鍥剧储寮曢攣澶辫触: {}", e)))?;
        if let Some(index) = indexes.get(&req.table) {
            let results = index.top_nodes(top_k);
            let maps: Vec<HashMap<String, serde_json::Value>> = results
                .iter()
                .map(|r| {
                    let resp = gs::build_degree_query_response(&req.table, r);
                    serde_json::from_value(resp).unwrap_or_default()
                })
                .collect();
            let total = maps.len() as u64;
            Ok(DsqpResponse {
                data: maps,
                total: Some(total),
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: Some("鍥炬祦绱㈠紩涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// ALT-Index 鏋勫缓
    pub fn execute_alt_index_build(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let max_error = req
            .data
            .get("max_error")
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as usize;

        let config = AltIndexConfig {
            max_error,
            use_art_fallback: true,
        };

        let mut indexes = super::ALT_INDEXES.write().map_err(|e| PksError::Internal(format!("鑾峰彇 ALT 绱㈠紩閿佸け璐? {}", e)))?;
        let idx = indexes.get_or_create(&req.table, config);

        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    if let (Some(k), Some(v)) = (
                        map.get("key").and_then(|v| v.as_i64()),
                        map.get("value").and_then(|v| v.as_u64()),
                    ) {
                        idx.insert(k, v as usize);
                    }
                }
            }
        }

        if let (Some(k), Some(v)) = (req.key, req.value) {
            idx.insert(k, v);
        }

        idx.build();

        let stats = idx.stats();
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("segments".into(), json!(stats.num_segments)),
                ("keys".into(), json!(stats.num_keys)),
            ])],
            total: Some(1),
            operation: "alt_index_build".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// ALT-Index 鏌ヨ
    pub fn execute_alt_index_lookup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let key = req
            .key
            .ok_or_else(|| PksError::ValidationError("key 瀛楁涓嶈兘涓虹┖".into()))?;

        let mut indexes = super::ALT_INDEXES.write().map_err(|e| PksError::Internal(format!("鑾峰彇 ALT 绱㈠紩閿佸け璐? {}", e)))?;
        if let Some(idx) = indexes.get_mut(&req.table) {
            match idx.lookup(key) {
                Some(value) => Ok(DsqpResponse {
                    data: vec![HashMap::from([
                        ("key".into(), json!(key)),
                        ("value".into(), json!(value)),
                    ])],
                    total: Some(1),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                }),
                None => Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: Some(format!("閿?{} 鏈壘鍒?, key)),
                    error_code: None,
                }),
            }
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "alt_index_lookup".into(),
                table: req.table.clone(),
                error: Some("ALT-Index 涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// ALT-Index 缁熻
    pub fn execute_alt_index_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let indexes = super::ALT_INDEXES.read().map_err(|e| PksError::Internal(format!("鑾峰彇 ALT 绱㈠紩閿佸け璐? {}", e)))?;
        if let Some(idx) = indexes.get(&req.table) {
            let stats = idx.stats();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("num_segments".into(), json!(stats.num_segments)),
                    ("num_keys".into(), json!(stats.num_keys)),
                    ("learned_hits".into(), json!(stats.learned_hits)),
                    ("art_hits".into(), json!(stats.art_hits)),
                    ("learned_ratio".into(), json!(format!("{:.2}%", stats.learned_ratio * 100.0))),
                ])],
                total: Some(1),
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: Some("ALT-Index 涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// CAMAL 鑷姩璋冧紭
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

        let mut tuners = super::CAMAL_TUNERS.write().map_err(|e| PksError::Internal(format!("鑾峰彇 CAMAL 璋冧紭鍣ㄩ攣澶辫触: {}", e)))?;
        let tuner = tuners
            .entry(req.table.clone())
            .or_insert_with(|| CamalTuner::new(wl, weights));

        let result = tuner.auto_tune(rounds);
        let best = tuner.best_params();
        let summary = tuner.summary();

        Ok(DsqpResponse {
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
        })
    }

    /// CAMAL 璋冧紭鐘舵€?    pub fn execute_camal_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let tuners = super::CAMAL_TUNERS.read().map_err(|e| PksError::Internal(format!("鑾峰彇 CAMAL 璋冧紭鍣ㄩ攣澶辫触: {}", e)))?;
        if let Some(tuner) = tuners.get(&req.table) {
            let summary = tuner.summary();
            Ok(DsqpResponse {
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
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: Some("CAMAL 璋冧紭鍣ㄤ笉瀛樺湪锛岃鍏堟墽琛?camal_tune".into()),
                error_code: None,
            })
        }
    }
}
