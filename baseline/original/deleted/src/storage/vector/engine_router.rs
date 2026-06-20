/// 澶氬紩鎿庡悜閲忔悳绱㈣矾鐢卞櫒
///
/// 鏍规嵁鏁版嵁閲忋€佹煡璇㈡ā寮忚嚜鍔ㄩ€夋嫨鏈€浼樺紩鎿庯細
/// - 灏忔暟鎹泦 (<10K)锛欻NSW锛堝唴瀛樼揣鍑戯紝鍥炬悳绱㈠揩锛?/// - 涓瓑鏁版嵁闆?(10K-100K)锛欻NSW + GPU 鎵归噺璺濈
/// - 澶ф暟鎹泦 (>100K)锛欼VF-PQ锛堟瀯寤哄揩锛屽唴瀛樹綆锛屾悳绱㈠揩锛?/// - 鎵归噺鏌ヨ (>32 鏉?锛欸PU 鍔犻€熻窛绂昏绠?///
/// 寮曟搸鍒囨崲闃堝€煎彲鍔ㄦ€佽皟鏁淬€?use std::sync::RwLock;

use super::distance::DistanceMetric;
use super::hnsw::{HnswConfig, HnswIndex, VectorId};
use super::ivf_pq::{IvfPqConfig, IvfPqIndex};
use super::quake_adaptive::{IndexCandidate, UTuneIndexSelector};

/// 寮曟搸绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EngineType {
    /// HNSW 鍥剧储寮曪紙灏忎腑鏁版嵁闆嗭紝楂樼簿搴︼級
    Hnsw,
    /// IVF-PQ 鍊掓帓涔樼Н閲忓寲锛堝ぇ鏁版嵁闆嗭紝楂橀€熷害浣庡唴瀛橈級
    IvfPq,
}

/// 寮曟搸璺敱鍣ㄩ厤缃?#[derive(Debug, Clone)]
pub struct RouterConfig {
    /// 鍚戦噺缁村害
    pub dim: usize,
    /// 璺濈搴﹂噺
    pub metric: DistanceMetric,
    /// 鍒囨崲鍒?IVF-PQ 鐨勬暟鎹噺闃堝€?    pub ivf_pq_threshold: usize,
    /// GPU 鎵归噺璺濈璁＄畻闃堝€?    pub gpu_batch_threshold: usize,
    /// 鑷姩鍚敤 PQ 鍘嬬缉鐨勬暟鎹噺闃堝€硷紙0 = 涓嶈嚜鍔級
    pub auto_pq_threshold: usize,
    /// 鑷姩鍒囨崲 FAVOR 杩囨护鎼滅储鐨勬暟鎹噺闃堝€?    pub favor_threshold: usize,
    /// IVF-PQ 閰嶇疆
    pub ivf_pq_config: IvfPqConfig,
    /// HNSW 閰嶇疆
    pub hnsw_config: HnswConfig,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            ivf_pq_threshold: 100_000,
            gpu_batch_threshold: 32,
            auto_pq_threshold: 50_000,
            favor_threshold: 20_000,
            ivf_pq_config: IvfPqConfig {
                nlist: 256,
                nprobe: 8,
                m: 8,
                dim: 128,
                metric: DistanceMetric::Cosine,
                kmeans_iters: 25,
            },
            hnsw_config: HnswConfig {
                m: 16,
                m0: 32,
                ef_construction: 100,
                ef_search: 100,
                level_mult: 1.0 / (16.0f64).ln(),
                metric: DistanceMetric::Cosine,
                dim: 128,
                pq_m: 0,
            },
        }
    }
}

/// 澶氬紩鎿庡悜閲忔悳绱㈣矾鐢卞櫒
pub struct VectorEngineRouter {
    config: RouterConfig,
    /// HNSW 寮曟搸锛堝缁堝瓨鍦紝鐢ㄤ簬灏忔暟鎹泦锛?    hnsw: HnswIndex,
    /// IVF-PQ 寮曟搸锛堝ぇ鏁版嵁闆嗘椂鍚敤锛?    ivf_pq: Option<IvfPqIndex>,
    /// 褰撳墠娲昏穬寮曟搸
    active_engine: EngineType,
    /// IVF-PQ 璁粌鏁版嵁缂撳啿
    training_buffer: Vec<Vec<f32>>,
    /// 鏄惁宸插畬鎴?IVF-PQ 璁粌
    ivf_pq_trained: bool,
    /// UTune 涓嶇‘瀹氭€ф劅鐭ョ储寮曢€夋嫨鍣紙澶嶆棪 + MSRA 2026锛?    utune: RwLock<UTuneIndexSelector>,
}

impl VectorEngineRouter {
    pub fn new(config: RouterConfig) -> Self {
        let dim = config.dim;
        let metric = config.metric;
        let hnsw_config = HnswConfig {
            dim,
            metric,
            ..config.hnsw_config.clone()
        };
        let ivf_pq_config = IvfPqConfig {
            dim,
            metric,
            ..config.ivf_pq_config.clone()
        };

        Self {
            hnsw: HnswIndex::new(hnsw_config),
            ivf_pq: Some(IvfPqIndex::new(ivf_pq_config)),
            active_engine: EngineType::Hnsw,
            training_buffer: Vec::new(),
            ivf_pq_trained: false,
            config,
            utune: RwLock::new(UTuneIndexSelector::new()),
        }
    }

    /// 鎻掑叆鍚戦噺锛堣嚜鍔ㄨ矾鐢卞紩鎿庯級
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) -> bool {
        // 鎬绘槸鍏堟彃鍏?HNSW
        self.hnsw.insert(id, vector.clone());

        // 缂撳啿璁粌鏁版嵁
        if !self.ivf_pq_trained {
            self.training_buffer.push(vector.clone());
        }

        // 妫€鏌ユ槸鍚﹀簲璇ュ垏鎹㈠埌 IVF-PQ
        let total = self.hnsw.len();
        if !self.ivf_pq_trained && total >= self.config.ivf_pq_threshold {
            self.train_ivf_pq();
        }

        // 鏅鸿兘閫傞厤锛氳嚜鍔ㄥ惎鐢?PQ 鍘嬬缉锛堝ぇ鏁版嵁閲忚妭鐪佸唴瀛橈級
        if self.config.auto_pq_threshold > 0
            && total >= self.config.auto_pq_threshold
            && !self.hnsw.is_pq_enabled()
        {
            let pq_m = (self.config.dim / 16).max(4).min(32);
            self.hnsw.enable_pq(pq_m);
        }

        // 濡傛灉宸茶缁?IVF-PQ锛屽悓鏃舵彃鍏?        if self.ivf_pq_trained {
            if let Some(ref mut ivf) = self.ivf_pq {
                ivf.insert(id, vector);
            }
        }

        true
    }

    /// 鎼滅储 top-K锛堣嚜鍔ㄩ€夋嫨寮曟搸锛?    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        // UTune: 鍜ㄨ绱㈠紩閫夋嫨鍣紝鍙兘瑕嗙洊寮曟搸閫夋嫨
        let (utune_choice, _is_explore) = self.utune.write().unwrap().select();
        let utune_engine = match utune_choice {
            IndexCandidate::Hnsw => EngineType::Hnsw,
            IndexCandidate::IvfPq => EngineType::IvfPq,
            IndexCandidate::Flat => EngineType::Hnsw, // Flat 閫€鍖栦负 HNSW
        };

        // 濡傛灉 UTune 寤鸿鐨勫紩鎿庡凡灏辩华锛屼紭鍏堜娇鐢?UTune 寤鸿
        let effective_engine = if utune_engine == EngineType::IvfPq && self.ivf_pq_trained {
            EngineType::IvfPq
        } else if utune_engine == EngineType::Hnsw {
            EngineType::Hnsw
        } else {
            self.active_engine
        };

        let start = std::time::Instant::now();
        let results = match effective_engine {
            EngineType::Hnsw => {
                // PQ 鍔犻€熸悳绱細鏁版嵁閲?>= pq_search_threshold 涓斿凡鍚敤 PQ 鏃惰蛋 rerank
                let total = self.hnsw.len();
                if total >= self.config.auto_pq_threshold && self.hnsw.is_pq_enabled() {
                    self.hnsw.search_with_rerank(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
            }
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
            }
        };

        // UTune: 璁板綍鎼滅储缁撴灉鐢ㄤ簬鍙嶉瀛︿範
        let latency_us = start.elapsed().as_micros() as u64;
        let recall_est = if results.len() >= k { 0.95 } else if results.is_empty() { 0.0 } else { results.len() as f32 / k as f32 };
        self.utune.write().unwrap().record_result(utune_choice, latency_us, recall_est);

        results
    }

    /// 鏅鸿兘杩囨护鎼滅储锛氭牴鎹暟鎹噺鑷姩閫夋嫨 FAVOR锛堝疄鏃跺壀鏋濓級鎴?over-fetch
    ///
    /// - < favor_threshold: over-fetch锛堝皬鏁版嵁闆嗗叏閮ㄥ湪缂撳瓨锛宱ver-fetch 鏇村揩锛?    /// - >= favor_threshold: FAVOR 瀹炴椂鍓灊锛堝ぇ鏁版嵁闆嗗噺灏戞棤鏁堟悳绱級
    pub fn search_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let total = self.hnsw.len();
        let use_favor = total >= self.config.favor_threshold;

        match self.active_engine {
            EngineType::Hnsw => {
                if use_favor {
                    // 澶ф暟鎹泦锛欶AVOR 瀹炴椂鍓灊
                    self.hnsw.search_filtered(query, k, filter)
                } else {
                    // 灏忔暟鎹泦锛歰ver-fetch + filter锛堢紦瀛樺弸濂斤級
                    let candidates = self.hnsw.search(query, k * 5);
                    let mut result: Vec<(VectorId, f32)> = candidates
                        .into_iter()
                        .filter(|(id, _)| filter(*id))
                        .collect();
                    result.truncate(k);
                    result
                }
            }
            EngineType::IvfPq => {
                // IVF-PQ: over-fetch + filter
                let candidates = self.search(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// 鎵归噺鎼滅储锛堣秴杩囬槇鍊艰嚜鍔ㄧ敤 GPU 鍔犻€燂級
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() { return vec![]; }

        // 灏忔壒閲忕洿鎺?CPU
        if queries.len() < self.config.gpu_batch_threshold {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }

        // 澶ф壒閲忥細鏍规嵁寮曟搸閫夋嫨绛栫暐
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.batch_search(queries, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.batch_search(queries, k)
                } else {
                    self.hnsw.batch_search(queries, k)
                }
            }
        }
    }

    /// 鍒犻櫎鍚戦噺
    pub fn remove(&mut self, id: VectorId) -> bool {
        let hnsw_ok = self.hnsw.remove(id);
        if self.ivf_pq_trained {
            if let Some(ref mut ivf) = self.ivf_pq {
                ivf.remove(id);
            }
        }
        hnsw_ok
    }

    pub fn len(&self) -> usize { self.hnsw.len() }
    pub fn is_empty(&self) -> bool { self.hnsw.is_empty() }
    pub fn active_engine(&self) -> EngineType { self.active_engine }

    /// 鑾峰彇褰撳墠寮曟搸绫诲瀷锛堝埆鍚嶏級
    pub fn current_engine(&self) -> EngineType { self.active_engine }

    /// 鑾峰彇 HNSW 寮曠敤锛堢敤浜?VectorStore 浠ｇ悊锛?    pub fn get_hnsw(&self) -> &HnswIndex { &self.hnsw }

    /// 鑾峰彇鍚戦噺缁村害
    pub fn dim(&self) -> usize { self.config.dim }

    /// 鑾峰彇蹇収
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.hnsw.snapshot()
    }

    /// 纰庣墖鍘嬬缉
    pub fn compact(&mut self) -> f64 {
        self.hnsw.compact()
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v3.9 鏂板锛欴ABS + Tribase 璺敱 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// DABS 璺濈鑷€傚簲鎼滅储锛圢eurIPS 2025锛?    ///
    /// 鑷姩閫夋嫨寮曟搸鎵ц DABS 鎼滅储锛?    /// - HNSW 娲昏穬鏃讹細浣跨敤 search_dabs锛堣窛绂昏嚜閫傚簲鏉熸悳绱級
    /// - IVF-PQ 娲昏穬鏃讹細浣跨敤 search_tribase锛堜笁瑙掍笉绛夊紡鍓灊锛?    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs(query, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search_tribase(query, k)
                } else {
                    self.hnsw.search_dabs(query, k)
                }
            }
        }
    }

    /// DABS 杩囨护鎼滅储锛堣窛绂昏嚜閫傚簲 + 缁撴瀯鍖栬繃婊わ級
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs_filtered(query, k, filter),
            EngineType::IvfPq => {
                // IVF-PQ: Tribase 鎼滅储 + 杩囨护
                let candidates = self.search_adaptive(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// 鎵嬪姩鍒囨崲寮曟搸
    pub fn set_engine(&mut self, engine: EngineType) {
        match engine {
            EngineType::IvfPq if !self.ivf_pq_trained => {
                // 闇€瑕佸厛璁粌
                self.train_ivf_pq();
            }
            _ => {}
        }
        self.active_engine = engine;
    }

    /// 杩斿洖 HNSW 绱㈠紩寮曠敤锛堢敤浜庢寔涔呭寲绛夛級
    pub fn hnsw_index(&self) -> &HnswIndex { &self.hnsw }

    /// 杩斿洖 IVF-PQ 绱㈠紩寮曠敤
    pub fn ivf_pq_index(&self) -> Option<&IvfPqIndex> { self.ivf_pq.as_ref() }

    /// UTune: 鑾峰彇鍚勭储寮曠殑骞冲潎寤惰繜缁熻
    pub fn utune_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        self.utune.read().unwrap().get_stats()
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v4.0 鏂板璺敱鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// P18: NaviX 鑷€傚簲杩囨护鎼滅储锛圴LDB 2025锛?    ///
    /// 鏍规嵁杩囨护閫夋嫨鐜囪嚜鍔ㄩ€夋嫨鏈€浼樻悳绱㈢瓥鐣ワ細
    /// - 楂橀€夋嫨鐜囷細鏍囧噯 FAVOR
    /// - 浣庨€夋嫨鐜囷細杩囨护浼樺厛
    /// - 鏋佷綆閫夋嫨鐜囷細鏆村姏鎼滅储
    pub fn search_navi_x<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        self.hnsw.search_navi_x(query, k, filter)
    }

    /// P19: Norm-Adaptive MIPS 鎼滅储锛圫IGMOD 2026锛?    ///
    /// 鏈€澶у唴绉悳绱紝閫傜敤浜庢帹鑽愮郴缁熴€佹敞鎰忓姏鏈哄埗绛夊満鏅€?    /// 浠呴€氳繃 HNSW 寮曟搸鎻愪緵锛堝浘绱㈠紩 MIPS 浼樺寲锛夈€?    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_mips(query, k)
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 鍐呴儴鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 璁粌 IVF-PQ 寮曟搸
    fn train_ivf_pq(&mut self) {
        if self.ivf_pq_trained { return; }
        if self.training_buffer.is_empty() { return; }

        // 浠?HNSW 鏀堕泦鎵€鏈夊悜閲忎綔涓鸿缁冩暟鎹?        let all_vectors: Vec<Vec<f32>> = self.hnsw.snapshot()
            .into_iter()
            .map(|(_, v)| v)
            .collect();

        if all_vectors.len() < self.config.ivf_pq_config.nlist {
            return; // 鏁版嵁閲忎笉澶熻缁?        }

        if let Some(ref mut ivf) = self.ivf_pq {
            ivf.train(&all_vectors);
            // 灏嗗凡鏈夋暟鎹彃鍏?IVF-PQ
            for (id, vec) in self.hnsw.snapshot() {
                ivf.insert(id, vec);
            }
            self.ivf_pq_trained = true;
            self.active_engine = EngineType::IvfPq;
            self.training_buffer.clear();
        }
    }
}
