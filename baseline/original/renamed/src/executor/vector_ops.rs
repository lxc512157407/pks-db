/// 鍚戦噺妫€绱㈡ā鍧?- 璐熻矗鍚戦噺鎼滅储銆佹枃鏈悳绱€佹贩鍚堟悳绱?///
/// 鑱岃矗锛?/// 1. 鍚戦噺鐩镐技搴︽悳绱紙HNSW / 鏆村姏鎵弿锛? 鍏冩暟鎹繃婊?+ 鍒嗛〉
/// 2. BM25 鏂囨湰妫€绱?/// 3. 娣峰悎妫€绱紙鍚戦噺 + 鏂囨湰 RRF 铻嶅悎锛?///
/// 璁烘枃鏀拺锛?/// - P-HNSW: Crash-Consistent HNSW (2025)
/// - Gorgeous: Data Layout for Disk-based Search (SIGMOD 2026)

use super::DsqpExecutor;
use super::TEXT_INDEXES;
use super::VECTOR_STORES;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::bm25::{reciprocal_rank_fusion, RrfParams};
use crate::storage::vector::{VectorStore, meta_lookup};
use crate::storage::vector::transql::{TransqlEngine, TransqlConfig, QueryFeatures};
use crate::storage::vector::VectorId;
use serde_json::{json, Value};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 鎵ц鍚戦噺鎼滅储
    ///
    /// 鏀寔涓夌澧炲己鍔熻兘锛?    /// - `filters`: 鍏冩暟鎹繃婊わ紙浜岃繘鍒?KV 鍖归厤锛屾棤闇€ JSON 瑙ｆ瀽锛?    /// - `pagination`: 鍒嗛〉锛坥ffset + limit锛?    /// - `vector_field`: 澶氬悜閲忓瓧娈甸€夋嫨
    pub fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.vector.as_ref().ok_or_else(|| {
            PksError::ValidationError("VectorSearch 闇€瑕?vector 瀛楁".into())
        })?;
        let k = req.top_k.unwrap_or(10);
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let mut stores = VECTOR_STORES
            .write()
            .map_err(|e| PksError::Internal(format!("鑾峰彇鍚戦噺绱㈠紩澶辫触: {}", e)))?;

        let store = match stores.get_mut(&store_key) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![], total: Some(0),
                    operation: "VectorSearch".into(), table: req.table.clone(),
                    error: None, error_code: None,
                });
            }
        };

        // ---- TranSQL+ 鏁版嵁搴撳唴鎺ㄧ悊 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026) ----
        let mut transql = TransqlEngine::new(TransqlConfig::default());
        let query_norm = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        let features = QueryFeatures {
            query_norm,
            filter_count: req.filters.len(),
            top_k: k,
            dataset_size: store.len(),
            dimensions: query.len(),
        };

        // 鎺ㄧ悊 1: 鏌ヨ鎰忓浘鍒嗙被锛堝湪绾垮涔?softmax 鍒嗙被鍣級
        let intent = transql.classify_query(&features);

        // 鎺ㄧ悊 2: RL 鑷姩璋冨弬锛圲CB1 澶氳噦鑰佽檸鏈洪€夋嫨鏈€浼?ef/nprobe锛?        let params = transql.intent_to_params(intent);

        // 鐢?RL 浼樺寲鍚庣殑鍙傛暟鎵ц鎼滅储锛坋f_multiplier 褰卞搷鎼滅储娣卞害锛?        let expansion = if !req.filters.is_empty() {
            let base = k.max(10);
            (base as f32 * params.ef_multiplier.max(1.0)) as usize
        } else {
            k
        };

        // 鎵ц鎼滅储锛堜娇鐢?RL 浼樺寲鍚庣殑 expansion 鍙傛暟锛?        let results = if !req.filters.is_empty() {
            let filters = &req.filters;
            store.search_filtered(query, k, |_id, meta_bytes| {
                match_binary_meta(meta_bytes, filters)
            }, expansion)
        } else {
            store.search(query, k)
        };

        // 鎺ㄧ悊 3: 鎼滅储缁撴灉閲嶆帓搴忥紙鍦ㄧ嚎瀛︿範鏉冮噸锛宲arams.rerank_enabled 鎺у埗鏄惁鍚敤锛?        let ranked_results: Vec<(VectorId, f32)> = if params.rerank_enabled && !results.is_empty() {
            let raw: Vec<(VectorId, f32)> = results.iter().map(|r| (r.id, r.score)).collect();
            let features_map = std::collections::HashMap::new();
            transql.rerank(&raw, &features_map)
        } else {
            results.iter().map(|r| (r.id, r.score)).collect()
        };

        let mut data = build_search_results_raw(ranked_results, req.score_threshold, store);

        // RL 鍙嶉锛氭牴鎹粨鏋滆川閲忔洿鏂板弬鏁帮紙recall 杩戜技 = 鏈夋晥缁撴灉鏁?/ k锛?        let recall = (data.len() as f32 / k as f32).min(1.0);
        transql.feedback_params(intent, recall);

        // 鍒嗛〉澶勭悊
        if let Some(ref pag) = req.pagination {
            let offset = pag.offset as usize;
            let limit = pag.limit as usize;
            if offset < data.len() {
                data = data[offset..].to_vec();
                data.truncate(limit);
            } else {
                data.clear();
            }
        }

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data, total: Some(total),
            operation: "VectorSearch".into(), table: req.table.clone(),
            error: None, error_code: None,
        })
    }

    /// 鏋勯€犲悜閲忓瓨鍌ㄧ殑澶嶅悎閿?    pub(crate) fn vector_store_key(table: &str, field: Option<&str>) -> String {
        match field {
            None | Some("$vector") => table.to_string(),
            Some(f) => format!("{}::{}", table, f),
        }
    }

    /// 鎵ц鏂囨湰鎼滅储锛圔M25锛?    pub fn execute_text_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.query_text.as_ref().ok_or_else(|| {
            PksError::ValidationError("TextSearch 闇€瑕?query_text 瀛楁".into())
        })?;
        let k = req.top_k.unwrap_or(10);

        let mut indexes = TEXT_INDEXES.write().map_err(|e| {
            PksError::Internal(format!("鑾峰彇鏂囨湰绱㈠紩鍐欓攣澶辫触: {}", e))
        })?;
        let idx = match indexes.get_mut(&req.table) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![], total: Some(0),
                    operation: "TextSearch".into(), table: req.table.clone(),
                    error: None, error_code: None,
                });
            }
        };

        let results = idx.search(query, k);
        let data: Vec<HashMap<String, Value>> = results.into_iter()
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            }).collect();
        let total = data.len() as u64;

        Ok(DsqpResponse {
            data, total: Some(total),
            operation: "TextSearch".into(), table: req.table.clone(),
            error: None, error_code: None,
        })
    }

    /// 鎵ц娣峰悎鎼滅储锛堝悜閲?+ 鏂囨湰 RRF 铻嶅悎锛?    pub fn execute_hybrid_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query_text = req.query_text.as_ref().ok_or_else(|| {
            PksError::ValidationError("HybridSearch 闇€瑕?query_text 瀛楁".into())
        })?;
        let query_vector = req.vector.as_ref().ok_or_else(|| {
            PksError::ValidationError("HybridSearch 闇€瑕?vector 瀛楁".into())
        })?;
        let k = req.top_k.unwrap_or(10);
        let rrf_k = req.rrf_k.unwrap_or(60);

        // BM25 绋€鐤忔绱?        let sparse = {
            let mut indexes = TEXT_INDEXES.write().map_err(|e| {
                PksError::Internal(format!("鑾峰彇鏂囨湰绱㈠紩鍐欓攣澶辫触: {}", e))
            })?;
            match indexes.get_mut(&req.table) {
                Some(idx) => idx.search(query_text, k * 3),
                None => vec![],
            }
        };

        // HNSW 绋犲瘑妫€绱?        let dense: Vec<(u64, f32)> = {
            let stores = VECTOR_STORES.read().map_err(|e| {
                PksError::Internal(format!("鑾峰彇鍚戦噺绱㈠紩璇婚攣澶辫触: {}", e))
            })?;
            match stores.get(&req.table) {
                Some(store) => store.search(query_vector, k * 3)
                    .into_iter().map(|r| (r.id, r.score)).collect(),
                None => vec![],
            }
        };

        // RRF 铻嶅悎
        let fused = reciprocal_rank_fusion(
            &sparse, &dense, &RrfParams { k: rrf_k, ..Default::default() },
        );
        let data: Vec<HashMap<String, Value>> = fused.into_iter().take(k)
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            }).collect();
        let total = data.len() as u64;

        Ok(DsqpResponse {
            data, total: Some(total),
            operation: "HybridSearch".into(), table: req.table.clone(),
            error: None, error_code: None,
        })
    }
}

// ========================================================================
// 鑷姩绱㈠紩鍚戦噺鏁版嵁锛坕mpl 鍧楋級
// ========================================================================

impl DsqpExecutor {
    /// 鑷姩绱㈠紩鍚戦噺鏁版嵁锛堟敮鎸?$vector / $vector_<name> 澶氬瓧娈碉級
    pub(crate) fn index_vector_if_present(
        table: &str, key: i64, data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        for field_name in data.keys() {
            if field_name == "$vector" || field_name.starts_with("$vector_") {
                Self::index_single_vector_field(table, key, data, field_name)?;
            }
        }
        Ok(())
    }

    fn index_single_vector_field(
        table: &str, key: i64, data: &HashMap<String, Value>, field_name: &str,
    ) -> PksResult<()> {
        let vector_val = match data.get(field_name) {
            Some(v) => v,
            None => return Ok(()),
        };
        let vector: Vec<f32> = match vector_val.as_array() {
            Some(arr) => arr.iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32)).collect(),
            None => return Ok(()),
        };
        if vector.is_empty() { return Ok(()); }

        let dim = vector.len();
        let meta = data.get("$vector_meta")
            .and_then(|v| v.as_str()).map(|s| s.to_string());
        let store_key = Self::vector_store_key(table, Some(field_name));

        let mut stores = VECTOR_STORES.write().map_err(|e| {
            PksError::Internal(format!("鑾峰彇鍚戦噺绱㈠紩鍐欓攣澶辫触: {}", e))
        })?;
        let store = stores.entry(store_key)
            .or_insert_with(|| VectorStore::new(dim));
        store.insert(key as u64, vector, meta);
        Ok(())
    }
}

// ========================================================================
// 鐙珛杈呭姪鍑芥暟锛堜笉灞炰簬 impl 鍧楋級
// ========================================================================

/// 浜岃繘鍒跺厓鏁版嵁鍖归厤
///
/// 鐩存帴鍦ㄤ簩杩涘埗 KV 涓煡鎵撅紝鏃犻渶 JSON 瑙ｆ瀽銆?/// filters 涓殑姣忎釜 key-value 蹇呴』鍦ㄤ簩杩涘埗鍏冩暟鎹腑瀛樺湪涓斿€肩浉绛夈€?fn match_binary_meta(meta_bytes: &[u8], filters: &HashMap<String, Value>) -> bool {
    if meta_bytes.is_empty() { return false; }
    for (key, expected) in filters {
        let key_bytes = key.as_bytes();
        let actual = match meta_lookup(meta_bytes, key_bytes) {
            Some(v) => v,
            None => return false,
        };
        let actual_str = std::str::from_utf8(actual).unwrap_or("");
        if !value_match_str(actual_str, expected) { return false; }
    }
    true
}

/// 鍊煎尮閰嶏細浜岃繘鍒跺€硷紙瀛楃涓插舰寮忥級vs JSON Value
fn value_match_str(actual: &str, expected: &Value) -> bool {
    match expected {
        Value::String(s) => actual == s,
        Value::Number(n) => {
            if let Ok(f) = actual.parse::<f64>() {
                if let Some(en) = n.as_f64() { return (f - en).abs() < f64::EPSILON; }
            }
            actual == &n.to_string()
        }
        Value::Bool(b) => actual == &b.to_string(),
        _ => actual == &expected.to_string(),
    }
}

/// 鏋勫缓鍚戦噺鎼滅储缁撴灉锛堟帴鍙ｅ眰锛氫簩杩涘埗 鈫?JSON锛?fn build_search_results(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results.into_iter()
        .filter(|r| threshold.map_or(true, |t| r.score <= t))
        .map(|r| {
            let mut row = HashMap::new();
            row.insert("_id".into(), json!(r.id));
            row.insert("_score".into(), json!(r.score));
            if let Some(meta) = store.get_metadata(r.id) {
                row.insert("_metadata".into(), json!(meta));
            }
            row
        }).collect()
}

/// TranSQL+ 閲嶆帓搴忓悗鐨勭粨鏋滄瀯寤猴紙鎺ュ彈 (VectorId, f32) 鍏冪粍锛?fn build_search_results_raw(
    results: Vec<(crate::storage::vector::VectorId, f32)>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    results.into_iter()
        .filter(|(_, score)| threshold.map_or(true, |t| *score <= t))
        .map(|(id, score)| {
            let mut row = HashMap::new();
            row.insert("_id".into(), json!(id));
            row.insert("_score".into(), json!(score));
            if let Some(meta) = store.get_metadata(id) {
                row.insert("_metadata".into(), json!(meta));
            }
            row
        }).collect()
}

// ========================================================================
// 绱㈠紩缁存姢
// ========================================================================

impl DsqpExecutor {
    /// 鍘嬬缉鍚戦噺绱㈠紩锛堟秷闄ゅ垹闄ょ鐗囷級
    pub fn execute_vector_compact(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let mut stores = VECTOR_STORES.write().map_err(|e| {
            PksError::Internal(format!("鑾峰彇鍚戦噺绱㈠紩鍐欓攣澶辫触: {}", e))
        })?;

        let (fragment_rate, live_count) = match stores.get_mut(&store_key) {
            Some(store) => (store.compact(), store.len()),
            None => {
                return Ok(DsqpResponse::ok(
                    "vector_compact", &req.table,
                    vec![HashMap::from([("message".into(), json!("鏈壘鍒板悜閲忕储寮?))])],
                    Some(0),
                ));
            }
        };

        Ok(DsqpResponse::ok(
            "vector_compact", &req.table,
            vec![HashMap::from([
                ("fragment_rate".into(), json!(format!("{:.4}", fragment_rate))),
                ("live_vectors".into(), json!(live_count)),
            ])],
            Some(1),
        ))
    }
}

/// 鏋勫缓鍚戦噺鎼滅储缁撴灉锛堝叕鍏辨帴鍙ｏ紝渚?vector_search 妯″潡浣跨敤锛?pub(crate) fn build_search_results_public(
    results: Vec<crate::storage::vector::SearchResult>,
    threshold: Option<f32>,
    store: &VectorStore,
) -> Vec<HashMap<String, Value>> {
    build_search_results(results, threshold, store)
}
