//! 鍚戦噺鎼滅储鎿嶄綔妯″潡
//!
//! 鑱岃矗锛?
//! 1. 鍚戦噺鐩镐技搴︽悳绱紙HNSW / 鏆村姏鎵弿锛? 鍏冩暟鎹繃婊?+ 鍒嗛〉
//! 2. 浜岃繘鍒跺厓鏁版嵁鍖归厤杈呭姪鍑芥暟
//! 3. 鎼滅储缁撴灉鏋勫缓杈呭姪鍑芥暟

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::vector::transql::{QueryFeatures, TransqlConfig, TransqlEngine};
use crate::storage::vector::VectorId;
use crate::storage::vector::{meta_lookup, DistanceMetric, VectorStore};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
// VT1: 娴嬮噺鐪熷疄鎼滅储寤惰繜锛岀敤浜?RL 鍙嶉锛堟浛浠ｄ箣鍓嶇殑 1000/reward 杩戜技锛?
use std::time::Instant;

use super::search_ops_helpers::*;

/// 鍏ㄥ眬 TransQL+ 寮曟搸锛堟寔涔呭寲 RL 瀛︿範鐘舵€侊紝璺ㄨ姹傜疮绉紭鍖栵級
static TRANSQL_ENGINE: once_cell::sync::Lazy<RwLock<TransqlEngine>> =
    once_cell::sync::Lazy::new(|| RwLock::new(TransqlEngine::new(TransqlConfig::default())));

// A77: 鍏ㄥ眬 WorkloadTuner 瀹炰緥锛岄伩鍏嶆瘡娆¤姹傞噸澶嶅垱寤?
pub(super) static WORKLOAD_TUNER: once_cell::sync::Lazy<
    crate::storage::vector::self_learning::workload::WorkloadTuner,
> = once_cell::sync::Lazy::new(|| {
    crate::storage::vector::self_learning::workload::WorkloadTuner::new()
});

impl DsqpExecutor {
    /// 鎵ц鍚戦噺鎼滅储
    ///
    /// 鏀寔涓夌澧炲己鍔熻兘锛?
    /// - `filters`: 鍏冩暟鎹繃婊わ紙浜岃繘鍒?KV 鍖归厤锛屾棤闇€ JSON 瑙ｆ瀽锛?
    /// - `pagination`: 鍒嗛〉锛坥ffset + limit锛?
    /// - `vector_field`: 澶氬悜閲忓瓧娈甸€夋嫨
    pub fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // OPT-5: 闆堕澶勭悊绠￠亾 鈥?浼樺厛浣跨敤瀹㈡埛绔凡褰掍竴鍖栫殑鍚戦噺锛岃烦杩囨湇鍔＄褰掍竴鍖?
        //
        // 瀹㈡埛绔彁渚?vector_normalized 鏃剁洿鎺ョ敤浜庢悳绱紝鍑忓皯 5-10% 寤惰繜銆?
        // 鍚﹀垯鍥為€€鍒板師濮?vector 瀛楁锛堝悜鍚庡吋瀹癸級銆?
        let query = req
            .vector_normalized
            .as_ref()
            .or(req.vector.as_ref())
            .ok_or_else(|| PksError::ValidationError("VectorSearch 闇€瑕?vector 瀛楁".into()))?;

        // 搂10.3.3: 鍚戦噺缁村害涓婇檺妫€鏌?
        const MAX_VECTOR_DIM: usize = 4096;
        if query.len() > MAX_VECTOR_DIM {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "VectorSearch".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "鍚戦噺缁村害 {} 瓒呰繃涓婇檺 {}",
                    query.len(),
                    MAX_VECTOR_DIM
                )),
                error_code: Some(crate::protocol::DsqpErrorCode::VectorDimLimit),
                retryable: Some(false),
                ..Default::default()
            });
        }

        let k = req.top_k.unwrap_or(10);
        let _index_read_guard = self.index_rebuild_lock().read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        // C3 淇锛氭悳绱㈡槸鍙鎿嶄綔锛屼娇鐢?read() 鑾峰彇 HashMap 璇婚攣锛?
        // clone Arc 鍚庣珛鍗抽噴鏀捐閿侊紝閬垮厤鎸佹湁鍐欓攣闃诲骞跺彂鎼滅储銆?
        let store_arc = {
            let stores = self.vector_stores()
                .read()
                .map_err(|e| PksError::Internal(format!("鑾峰彇鍚戦噺绱㈠紩澶辫触: {}", e)))?;
            match stores.get(&store_key) {
                Some(s) => Arc::clone(s),
                None => {
                    return Ok(DsqpResponse {
                        status: "success".into(),
                        data: vec![],
                        total: Some(0),
                        operation: "VectorSearch".into(),
                        table: req.table.clone(),
                        error: None,
                        error_code: None,
                        ..Default::default()
                    });
                }
            }
        }; // HashMap 璇婚攣鍦ㄦ閲婃斁

        let mut store = store_arc.lock();

        // ---- TranSQL+ 鏁版嵁搴撳唴鎺ㄧ悊 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026) ----
        // 浣跨敤鍏ㄥ眬鎸佷箙寮曟搸锛孯L 鍙嶉璺ㄨ姹傜疮绉?
        let mut transql = TRANSQL_ENGINE
            .write()
            .map_err(|e| PksError::Internal(format!("TransQL 寮曟搸閿佽幏鍙栧け璐? {}", e)))?;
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

        // A12: 娑堣垂 index_needs_rebuild 鏍囧織 鈥?婕傜Щ妫€娴嬭Е鍙戠湡姝ｇ殑 HNSW 绱㈠紩閲嶅缓
        // 鎺ュ叆 rebuild_hnsw_from_vectors锛堥搧寰嬪叓锛氭暟鎹祦閫氾紝婕傜Щ妫€娴嬬粨鏋滃繀椤昏娑堣垂锛?
        if transql.index_needs_rebuild {
            transql.index_needs_rebuild = false;
            let vectors = store.snapshot();
            let cfg = store.config();
            let dim = cfg.dim;
            let metric = cfg.metric;
            let new_hnsw =
                crate::storage::hnsw_persist::rebuild_hnsw_from_vectors(&vectors, dim, metric);
            // 鏇挎崲搴曞眰 HNSW 绱㈠紩锛氫涪寮冩棫鍥撅紙鍚檲鏃ч偦灞?鍘嬬缉鐘舵€侊級锛岀敤鍏ㄦ柊寤哄浘鎺ョ
            let _old = std::mem::replace(&mut store.router.hnsw, new_hnsw);
            tracing::warn!(
                rebuilt_vectors = vectors.len(),
                dim,
                "A12: 婕傜Щ瑙﹀彂 HNSW 绱㈠紩瀹為檯閲嶅缓锛坮ebuild_hnsw_from_vectors锛?
            );
        }

        // 鎺ㄧ悊 2: RL 鑷姩璋冨弬锛圲CB1 澶氳噦鑰佽檸鏈洪€夋嫨鏈€浼?ef/nprobe锛?
        let params = transql.intent_to_params(intent);

        // 鐢?RL 浼樺寲鍚庣殑鍙傛暟鎵ц鎼滅储锛坋f_multiplier 褰卞搷鎼滅储娣卞害锛?
        // C5 淇锛氭棤杩囨护鍦烘櫙涔熷簲浣跨敤 ef_multiplier锛屽惁鍒?RL 璋冨弬瀵圭函鍚戦噺鎼滅储鏃犳晥銆?
        // 鏈夎繃婊ゆ椂鍩轰簬杩囨护鍚庡€欓€夐泦澶у皬鏀惧ぇ锛屾棤杩囨护鏃跺熀浜?k 鏀惧ぇ锛圚NSW ef 鍙傛暟锛夈€?
        let base = k.max(10);
        let expansion = (base as f32 * params.ef_multiplier.max(1.0)) as usize;

        // 鏅鸿兘璺敱锛氭牴鎹姹傚弬鏁板拰璺濈搴﹂噺閫夋嫨鏈€浼樻悳绱㈢畻娉?
        // 璺敱浼樺厛绾э細via["algorithm"] 鏄惧紡鎸囧畾 > WorkloadTuner 鏅鸿兘鎺ㄨ崘 > 璺濈搴﹂噺鑷姩璺敱 > 榛樿 search
        let user_algo = req.via.get("algorithm").map(|s| s.as_str());
        let metric = store.config().metric;

        // 妫€鏌ヨ姹傚弬鏁颁腑鏄惁鎸囧畾 inner_product / ip 搴﹂噺锛圡IPS 璺緞鍙敤锛?
        if let Some(m) = req.via.get("metric").map(|s| s.as_str()) {
            if m == "inner_product" || m == "ip" {
                tracing::info!("MIPS path available via store.search_mips()");
            }
        }

        // H4/M5: 绠楁硶閫夋嫨鎻愬彇涓虹嫭绔嬪嚱鏁帮紙娑堥櫎涓诲嚱鏁拌繃闀?+ 绠楁硶璺敱鍒嗘敮杩囧锛?
        let algorithm =
            select_search_algorithm(user_algo, query.len(), k, req.filters.len(), store.len());

        // VT1: 娴嬮噺鎼滅储闃舵鐪熷疄鑰楁椂锛堝惈璺敱銆佽繃婊ゃ€佸€欓€夌瓫閫夛級锛岀敤浜?RL 鍙嶉
        let search_start = Instant::now();
        // H4/M5: 鎼滅储鎵ц鍒嗗彂鎻愬彇涓虹嫭绔嬪嚱鏁?
        let results = execute_search_dispatch(
            &mut store,
            &algorithm,
            query,
            k,
            &req.filters,
            expansion,
            metric,
        );

        // 鎺ㄧ悊 3: 鎼滅储缁撴灉閲嶆帓搴忥紙鍦ㄧ嚎瀛︿範鏉冮噸锛宲arams.rerank_enabled 鎺у埗鏄惁鍚敤锛?
        let ranked_results: Vec<(VectorId, f32)> = if params.rerank_enabled && !results.is_empty() {
            let raw: Vec<(VectorId, f32)> = results.iter().map(|r| (r.id, r.score)).collect();
            let features_map = std::collections::HashMap::new();
            transql.rerank(&raw, &features_map)
        } else {
            results.iter().map(|r| (r.id, r.score)).collect()
        };

        let mut data = build_search_results_raw(ranked_results, req.score_threshold, &store);

        // RL 鍙嶉锛氭牴鎹粨鏋滆川閲忔洿鏂板弬鏁帮紙recall 杩戜技 = 鏈夋晥缁撴灉鏁?/ k锛?
        // M12 淇锛氫箣鍓嶇敤 data.len()锛坰core_threshold 杩囨护 + 鍒嗛〉鍚庣殑鏁伴噺锛夛紝
        // 浼氫綆浼扮湡瀹炲彫鍥炵巼锛屽鑷?RL 鍦?score_threshold 杈冮珮鏃堕敊璇垽瀹?ef 涓嶈冻銆?
        // 鐜板湪鐢?results.len()锛堟悳绱㈤樁娈佃繑鍥炵殑鍘熷鍊欓€夋暟锛夎绠?recall銆?
        let recall = (results.len() as f32 / k as f32).min(1.0);
        // VT1: 鐢ㄧ湡瀹炴祴閲忕殑鎼滅储鑰楁椂鏇夸唬涔嬪墠 1000/reward 鐨勮繎浼煎€?
        let latency_us = search_start.elapsed().as_micros() as u64;
        // A17: 浼犲叆鐪熷疄鐨?dim/k/total_vectors/has_filter/filter_count
        transql.feedback_params(
            intent,
            recall,
            query.len(),
            k,
            store.len(),
            !req.filters.is_empty(),
            req.filters.len(),
            latency_us,
        );

        // F2: VCache 闃堝€煎弽棣?鈥?recall > 0.8 琛ㄧず缁撴灉璐ㄩ噺濂斤紝闄嶄綆闃堝€硷紙鏇村鏉撅級
        let _ = store.feedback_cache(recall > 0.8);

        // A78: 鍦ㄥ垎椤靛墠璁板綍 total锛堝垎椤靛悗涓嶅簲鏀瑰彉鎬诲尮閰嶆暟锛?
        let total = data.len() as u64;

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

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "VectorSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 鏋勯€犲悜閲忓瓨鍌ㄧ殑澶嶅悎閿?
    pub(crate) fn vector_store_key(table: &str, field: Option<&str>) -> String {
        match field {
            None | Some("$vector") => table.to_string(),
            Some(f) => format!("{}::{}", table, f),
        }
    }
}
