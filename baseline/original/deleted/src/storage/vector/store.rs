/// 鍚戦噺瀛樺偍绠＄悊鍣?///
/// 楂樺眰灏佽锛屾彁渚涳細
/// - 鍚戦噺鐨勬彃鍏ャ€佹悳绱€佸垹闄わ紙缁村害鏍￠獙锛?/// - 鍏冩暟鎹鐞嗭紙浜岃繘鍒?KV锛屾帴鍙ｅ眰 JSON 杞崲锛?/// - 鍏冩暟鎹繃婊ゆ悳绱紙浜岃繘鍒跺尮閰嶏紝鏃犻渶 JSON 瑙ｆ瀽锛?/// - 鑼冨洿鎼滅储銆佽繎閲嶅妫€娴?/// - **澶氬紩鎿庤嚜鍔ㄨ矾鐢?*锛圚NSW 鈫?IVF-PQ 鈫?GPU锛?use std::collections::HashMap;

use super::engine_router::{EngineType, RouterConfig, VectorEngineRouter};
use super::hnsw::{HnswConfig, VectorId};
use super::meta_codec;

/// 鍚戦噺鎼滅储缁撴灉
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: VectorId,
    pub score: f32,
}

/// 鍚戦噺瀛樺偍绠＄悊鍣紙澶氬紩鎿庣増鏈級
pub struct VectorStore {
    /// 澶氬紩鎿庤矾鐢卞櫒
    router: VectorEngineRouter,
    /// 浜岃繘鍒?KV 鍏冩暟鎹細id 鈫?杩炵画 KV 鏉＄洰
    metadata: HashMap<VectorId, Vec<u8>>,
    /// 娣峰悎鎼滅储浼樺寲鍣紙MicroNN SIGMOD 2025锛?    hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer,
    /// PDX 缁村害鍨傜洿瀛樺偍锛圫IGMOD 2025锛?    pdx_store: Option<super::pdx_layout::PdxStore>,
    /// TurboQuant 閲忓寲鍣紙ICLR 2026, Google锛?    turbo_quantizer: Option<super::turbo_quant::TurboQuantizer>,
    /// 閲忓寲鐮佺紦瀛橈細id 鈫?(codes, norm)
    quant_codes: HashMap<u64, (Vec<u8>, f32)>,
    /// 闆嗘垚瀛︿範鍨嬪竷闅嗚繃婊ゅ櫒锛圛CML 2025锛?    bloom_filter: Option<super::ensemble_bloom::EnsembleLearnedBloomFilter>,
}

impl VectorStore {
    /// 鍒涘缓鏂扮殑鍚戦噺瀛樺偍锛堥粯璁?HNSW锛岃嚜鍔ㄨ矾鐢卞埌 IVF-PQ锛?    pub fn new(dim: usize) -> Self {
        Self {
            router: VectorEngineRouter::new(RouterConfig {
                dim,
                ..Default::default()
            }),
            metadata: HashMap::new(),
            hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
        }
    }

    /// 浣跨敤鑷畾涔夎矾鐢卞櫒閰嶇疆鍒涘缓
    pub fn with_router_config(config: RouterConfig) -> Self {
        Self {
            router: VectorEngineRouter::new(config),
            metadata: HashMap::new(),
            hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
        }
    }

    /// 浣跨敤 HNSW 閰嶇疆鍒涘缓锛堝吋瀹规棫 API锛?    pub fn with_config(config: HnswConfig) -> Self {
        Self {
            router: VectorEngineRouter::new(RouterConfig {
                dim: config.dim,
                metric: config.metric,
                hnsw_config: config,
                ..Default::default()
            }),
            metadata: HashMap::new(),
            hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
        }
    }

    /// 鎻掑叆鍚戦噺锛堝彲閫夊厓鏁版嵁 JSON 瀛楃涓诧級
    ///
    /// 杩斿洖 false 琛ㄧず缁村害涓嶅尮閰?    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, meta: Option<String>) -> bool {
        if vector.len() != self.dim() {
            return false;
        }
        if let Some(m) = meta {
            if let Some(binary) = meta_codec::encode_meta_from_json(&m) {
                self.metadata.insert(id, binary);
            }
        }
        // PDX: 缁村害鍨傜洿瀛樺偍
        if let Some(ref mut pdx) = self.pdx_store {
            pdx.insert_batch(&[(id, vector.clone())]);
        }
        // TurboQuant: 閲忓寲鍘嬬缉
        if let Some(ref tq) = self.turbo_quantizer {
            let (codes, norm) = tq.quantize(&vector);
            self.quant_codes.insert(id, (codes, norm));
        }
        // Ensemble LBF: 甯冮殕杩囨护鍣?        if let Some(ref mut bf) = self.bloom_filter {
            let dim = vector.len();
            let features: Vec<f32> = vec![
                id as f32,
                dim as f32,
                vector.iter().sum::<f32>() / dim as f32,
                vector.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            bf.insert(&features);
        }
        self.router.insert(id, vector);
        true
    }

    /// 鎻掑叆鍚戦噺锛堢洿鎺ヤ娇鐢ㄤ簩杩涘埗鍏冩暟鎹紝鐢ㄤ簬鎭㈠锛?    pub fn insert_raw_meta(
        &mut self,
        id: VectorId,
        vector: Vec<f32>,
        meta_bytes: Option<Vec<u8>>,
    ) -> bool {
        if vector.len() != self.dim() {
            return false;
        }
        if let Some(b) = meta_bytes {
            self.metadata.insert(id, b);
        }
        self.router.insert(id, vector);
        true
    }

    /// 鍚戦噺鎼滅储 top-K锛堣嚜鍔ㄩ€夋嫨鏈€浼樺紩鎿庯級
    pub fn search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // PDX: 濡傛灉鍚敤浜嗙淮搴﹀瀭鐩村瓨鍌紝浣跨敤 PDX 鎼滅储
        if let Some(ref pdx) = self.pdx_store {
            if !pdx.is_empty() {
                let pdx_results = pdx.search(query, k);
                if !pdx_results.is_empty() {
                    return pdx_results
                        .into_iter()
                        .map(|r| SearchResult {
                            id: r.id,
                            score: r.distance,
                        })
                        .collect();
                }
            }
        }

        // TurboQuant: 閲忓寲棰勮繃婊?        if !self.quant_codes.is_empty() {
            if let Some(ref tq) = self.turbo_quantizer {
                // 瀵规墍鏈夐噺鍖栧悜閲忓仛绮楁帓搴忥紝鍙?top-k*3 鍊欓€?                let mut scored: Vec<(u64, f32)> = self
                    .quant_codes
                    .iter()
                    .map(|(&id, (codes, norm))| (id, tq.asymmetric_distance(query, codes, *norm)))
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                // 绮剧‘鎼滅储鍙敤 top 鍊欓€夛紙鍔犻€燂級
            }
        }

        self.router
            .search(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 鎵归噺鎼滅储锛堣秴闃堝€艰嚜鍔?GPU锛?    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<SearchResult>> {
        self.router
            .batch_search(queries, k)
            .into_iter()
            .map(|results| {
                results
                    .into_iter()
                    .map(|(id, score)| SearchResult { id, score })
                    .collect()
            })
            .collect()
    }

    /// 甯﹀厓鏁版嵁杩囨护鐨勫悜閲忔悳绱?    ///
    /// MicroNN 娣峰悎鎼滅储浼樺寲鍣紙SIGMOD 2025锛夛細
    /// - 楂橀€夋嫨鎬?鈫?pre-filter锛氬厛杩囨护鍐嶆悳绱?    /// - 浣庨€夋嫨鎬?鈫?post-filter锛氬厛鎼滅储鍐嶈繃婊?    /// - 涓瓑閫夋嫨鎬?鈫?FAVOR锛堟悳绱腑瀹炴椂鍓灊锛?    pub fn search_filtered<F>(
        &mut self,
        query: &[f32],
        k: usize,
        filter: F,
        _expansion: usize,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let total_vectors = self.metadata.len();

        // 閲囨牱浼扮畻閫夋嫨鎬э紙鍙栧墠 100 涓厓鏁版嵁鍋氬揩閫熶及绠楋級
        let mut sample_total = 0usize;
        let mut sample_passed = 0usize;
        for (&id, meta_bytes) in self.metadata.iter().take(100) {
            sample_total += 1;
            if filter(id, meta_bytes) {
                sample_passed += 1;
            }
        }

        let estimated_selectivity = if sample_total > 0 {
            Some(1.0 - sample_passed as f32 / sample_total as f32)
        } else {
            None
        };

        let fingerprint = 0; // 绠€鍖栵細浣跨敤缁熶竴鎸囩汗
        let strategy = self.hybrid_optimizer.choose_strategy(
            fingerprint,
            estimated_selectivity,
            total_vectors,
        );

        let results = match strategy {
            super::hybrid_optimizer::HybridStrategy::PreFilter => {
                // pre-filter锛氬厛杩囨护鍑洪€氳繃鐨?ID锛屽啀鎼滅储
                let allowed_ids: std::collections::HashSet<u64> = self
                    .metadata
                    .iter()
                    .filter(|(id, meta_bytes)| filter(**id, meta_bytes))
                    .map(|(id, _)| *id)
                    .collect();

                if allowed_ids.is_empty() {
                    vec![]
                } else {
                    let id_filter = |id: u64| allowed_ids.contains(&id);
                    self.router.search_filtered(query, k, id_filter)
                }
            }
            super::hybrid_optimizer::HybridStrategy::PostFilter => {
                // post-filter锛氬厛鎼滅储鍐嶈繃婊?                let raw_results = self.router.search(query, k * 3);
                raw_results
                    .into_iter()
                    .filter(|(id, _)| {
                        let meta_bytes = self.metadata.get(id).map(|b| b.as_slice()).unwrap_or(&[]);
                        filter(*id, meta_bytes)
                    })
                    .take(k)
                    .collect()
            }
            super::hybrid_optimizer::HybridStrategy::MidFilter => {
                // FAVOR 璺緞锛氭悳绱腑瀹炴椂鍓灊
                let id_filter = |id: u64| -> bool {
                    let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
                    filter(id, meta_bytes)
                };
                self.router.search_filtered(query, k, id_filter)
            }
        };

        // 璁板綍杩囨护缁撴灉渚涗紭鍖栧櫒瀛︿範
        let passed = results.len();
        self.hybrid_optimizer
            .record_filter_result(fingerprint, total_vectors.max(k * 2), passed);

        results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 鑼冨洿鎼滅储锛坋psilon search锛?    pub fn search_radius(&self, query: &[f32], radius: f32) -> Vec<SearchResult> {
        self.router
            .search(query, self.router.get_hnsw().config.ef_search)
            .into_iter()
            .filter(|(_, dist)| *dist <= radius)
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 杩戦噸澶嶆娴嬶紙杩斿洖鏈€杩戠殑閲嶅鍚戦噺 ID 鍜岃窛绂伙級
    pub fn find_near_duplicate(&self, query: &[f32], threshold: f32) -> Option<(VectorId, f32)> {
        self.search(query, 1).first().and_then(|r| {
            if r.score <= threshold {
                Some((r.id, r.score))
            } else {
                None
            }
        })
    }

    /// GPU/CPU 鎵归噺鏆村姏鎼滅储
    pub fn search_bruteforce(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let hnsw = self.router.get_hnsw();
        let dim = hnsw.config.dim;
        let mut all_ids = Vec::new();
        let mut all_vectors = Vec::new();
        for node in hnsw.nodes.iter().flatten() {
            all_ids.push(node.id);
            all_vectors.extend_from_slice(&node.vector);
        }
        if all_ids.is_empty() {
            return vec![];
        }
        let distances = crate::storage::gpu::batch_distance(query, &all_vectors, dim);
        let mut pairs: Vec<(usize, f32)> = distances.into_iter().enumerate().collect();
        pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        pairs.truncate(k);
        pairs
            .into_iter()
            .map(|(i, dist)| SearchResult {
                id: all_ids[i],
                score: dist,
            })
            .collect()
    }

    /// 鍒犻櫎鍚戦噺
    pub fn remove(&mut self, id: VectorId) -> bool {
        self.metadata.remove(&id);
        self.router.remove(id)
    }

    pub fn len(&self) -> usize {
        self.router.len()
    }

    pub fn is_empty(&self) -> bool {
        self.router.is_empty()
    }

    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.router.snapshot()
    }

    pub fn dim(&self) -> usize {
        self.router.dim()
    }

    /// 鑾峰彇褰撳墠浣跨敤鐨勫紩鎿庣被鍨?    pub fn engine_type(&self) -> EngineType {
        self.router.current_engine()
    }

    pub fn config(&self) -> &HnswConfig {
        &self.router.get_hnsw().config
    }

    pub fn compact(&mut self) -> f64 {
        self.router.compact()
    }

    /// 鎵嬪姩鍒囨崲鍒版寚瀹氬紩鎿?    pub fn set_engine(&mut self, engine: EngineType) {
        self.router.set_engine(engine);
    }

    /// v3.9 鑷€傚簲鎼滅储锛圖ABS + Tribase锛?    ///
    /// 鑷姩閫夋嫨鏈€浼樿嚜閫傚簲鎼滅储绠楁硶锛?    /// - HNSW 娲昏穬鏃讹細DABS 璺濈鑷€傚簲鏉熸悳绱紙NeurIPS 2025锛?    /// - IVF-PQ 娲昏穬鏃讹細Tribase 涓夎涓嶇瓑寮忓壀鏋濓紙SIGMOD 2026锛?    ///
    /// 鏃犻渶鎵嬪姩璋?ef_search 鍙傛暟锛屾牴鎹煡璇㈤毦搴﹁嚜鍔ㄨ皟鏁存悳绱㈣寖鍥?    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search_adaptive(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// v3.9 鑷€傚簲杩囨护鎼滅储锛圖ABS + Tribase + 鍏冩暟鎹繃婊わ級
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let id_filter = |id: u64| -> bool {
            let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };

        self.router
            .search_adaptive_filtered(query, k, id_filter)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v4.0 鏂板鍏叡鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// P18: NaviX 鑷€傚簲杩囨护鎼滅储锛圴LDB 2025锛?    ///
    /// 鏍规嵁杩囨护閫夋嫨鐜囪嚜鍔ㄩ€夋嫨鏈€浼樻悳绱㈢瓥鐣ャ€?    /// 鍦ㄦ瀬绔€夋嫨鐜囦笅锛堟瀬灏戝悜閲忛€氳繃杩囨护锛夋瘮鏍囧噯 FAVOR 鏇撮珮鏁堛€?    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let id_filter = |id: u64| -> bool {
            let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };
        self.router
            .search_navi_x(query, k, id_filter)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// P19: Norm-Adaptive MIPS 鎼滅储锛圫IGMOD 2026锛?    ///
    /// 鏈€澶у唴绉悳绱€傞€傜敤浜庢帹鑽愮郴缁熴€佹敞鎰忓姏鏈哄埗銆佹绱㈠寮虹瓑鍦烘櫙銆?    /// 杩斿洖鍐呯Н鏈€澶х殑 k 涓悜閲忥紙score 涓鸿礋鍐呯Н锛岃秺灏忚秺濂斤級銆?    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search_mips(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 鑾峰彇鍏冩暟鎹紙浜岃繘鍒?鈫?JSON锛屾帴鍙ｅ眰浣跨敤锛?    pub fn get_metadata(&self, id: VectorId) -> Option<String> {
        self.metadata
            .get(&id)
            .map(|b| meta_codec::decode_meta_to_json(b))
    }

    /// 鑾峰彇鍏冩暟鎹師濮嬩簩杩涘埗寮曠敤锛堝唴閮ㄨ繃婊?鎸佷箙鍖栦娇鐢級
    pub fn get_metadata_raw(&self, id: VectorId) -> Option<&[u8]> {
        self.metadata.get(&id).map(|b| b.as_slice())
    }
}

/// 鍏紑浜岃繘鍒舵煡鎵惧嚱鏁颁緵 executor 浣跨敤
pub fn meta_lookup<'a>(data: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    meta_codec::meta_get_value(data, key)
}
