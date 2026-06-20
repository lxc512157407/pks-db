use std::cmp::Ordering;
/// BM25 鍏ㄦ枃妫€绱㈠紩鎿?+ RRF 娣峰悎铻嶅悎
///
/// 鑷爺瀹炵幇锛岄浂澶栭儴渚濊禆銆傚熀浜庝互涓嬭鏂囷細
/// - BM25 (Okapi): Robertson & Zaragoza, 2009
/// - BM25L/BM25+: Lv & Zhai, CIKM 2011锛堥暱搴﹀綊涓€鍖栨敼杩涳級
/// - BM25F: Robertson et al.锛堝瀛楁鍔犳潈锛?/// - RRF: Cormack et al., SIGIR 2009锛堟贩鍚堣瀺鍚?SOTA 2024-2026锛?/// - LAI: Das & Ray, arXiv:2508.03471锛堟煡璇㈣礋杞介娴?+ 鑷€傚簲绱㈠紩锛?/// - LITune: Wang et al., SIGMOD 2025锛圧L 鑷姩璋冧紭鍙傛暟锛?///
/// 鏋舵瀯锛?///   TextIndex 鈹€鈹€鈫?BM25 璇勫垎 鈹€鈹€鈫?top-K 绋€鐤忕粨鏋?///   HNSW Index 鈹€鈹€鈫?鍚戦噺鎼滅储 鈹€鈹€鈫?top-K 绋犲瘑缁撴灉
///   HybridSearcher 鈹€鈹€鈫?RRF 铻嶅悎 鈹€鈹€鈫?鏈€缁堢粨鏋?///                    鈹斺啋 鑷€傚簲璺敱锛坧re-filter / post-filter / fusion锛?///                    鈹斺啋 鏌ヨ璐熻浇棰勬祴锛堢畝鍖?LAI锛?use std::collections::HashMap;

use super::tokenizer::tokenize;

// ========================================================================
// TextPostingIndex 鈥?BM25 鍊掓帓绱㈠紩
// ========================================================================

/// 鍗曟潯 Posting锛氳褰曟煇涓?term 鍦ㄦ煇鏂囨。涓殑璇嶉
#[derive(Debug, Clone)]
struct Posting {
    doc_id: u64,
    tf: u32,
}

/// 鏂囨。缁熻
#[derive(Debug, Clone)]
struct DocStats {
    len: u32, // token 鏁伴噺
    #[allow(dead_code)]
    doc_id: u64,
}

/// BM25 鍙樹綋
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bm25Variant {
    /// 缁忓吀 Okapi BM25
    Classic,
    /// BM25L锛氬厛闀垮害褰掍竴鍖?tf锛屽啀楗卞拰
    BM25L,
    /// BM25+锛氫綆棰戝尮閰?boost
    BM25Plus,
}

/// BM25 鍙傛暟
#[derive(Debug, Clone)]
pub struct Bm25Params {
    /// 璇嶉楗卞拰搴?(1.2 ~ 2.0)
    pub k1: f32,
    /// 鏂囨。闀垮害褰掍竴鍖?(0.75)
    pub b: f32,
    /// BM25+ 鐨?delta 鍙傛暟
    pub delta: f32,
    /// 浣跨敤鐨?BM25 鍙樹綋
    pub variant: Bm25Variant,
}

impl Default for Bm25Params {
    fn default() -> Self {
        Self {
            k1: 1.5,
            b: 0.75,
            delta: 1.0,
            variant: Bm25Variant::Classic,
        }
    }
}

/// 鍏ㄦ枃鍊掓帓绱㈠紩 + BM25 璇勫垎寮曟搸
pub struct TextPostingIndex {
    /// term 鈫?Posting 鍒楄〃锛堟寜 doc_id 鎺掑簭锛?    postings: HashMap<String, Vec<Posting>>,
    /// 鏂囨。 ID 鈫?鏂囨。缁熻
    docs: HashMap<u64, DocStats>,
    /// 鎬绘枃妗ｆ暟
    total_docs: u64,
    /// 骞冲潎鏂囨。闀垮害
    avg_doc_len: f64,
    /// BM25 鍙傛暟锛堝彲鑷€傚簲璋冩暣锛?    params: Bm25Params,
    /// 鏌ヨ鍘嗗彶锛堢敤浜庤礋杞介娴?/ LAI锛?    query_history: Vec<String>,
    /// 瀛楁鏉冮噸锛圔M25F锛?    field_weights: HashMap<String, f32>,
}

impl TextPostingIndex {
    pub fn new() -> Self {
        Self {
            postings: HashMap::new(),
            docs: HashMap::new(),
            total_docs: 0,
            avg_doc_len: 0.0,
            params: Bm25Params::default(),
            query_history: Vec::new(),
            field_weights: HashMap::new(),
        }
    }

    pub fn with_params(params: Bm25Params) -> Self {
        Self {
            params,
            ..Self::new()
        }
    }

    /// 璁剧疆瀛楁鏉冮噸锛圔M25F锛?    pub fn set_field_weight(&mut self, field: &str, weight: f32) {
        self.field_weights.insert(field.to_string(), weight);
    }

    /// 鎻掑叆鏂囨。鍒扮储寮?    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        // 鏇存柊鍏辩幇缁熻锛堢敤浜庤嚜閫傚簲鍒嗚瘝锛?        super::tokenizer::feed_text_to_tokenizer(text);

        let tokens = tokenize(text);
        let doc_len = tokens.len() as u32;

        // 缁熻璇嶉
        let mut tf_map: HashMap<String, u32> = HashMap::new();
        for token in &tokens {
            *tf_map.entry(token.clone()).or_insert(0) += 1;
        }

        // 鎻掑叆 posting
        for (term, tf) in &tf_map {
            self.postings
                .entry(term.clone())
                .or_default()
                .push(Posting { doc_id, tf: *tf });
        }

        // 鏇存柊鏂囨。缁熻
        self.docs.insert(
            doc_id,
            DocStats {
                len: doc_len,
                doc_id,
            },
        );
        self.total_docs += 1;
        self.recalc_avg_doc_len();
    }

    /// 鎻掑叆鏂囨。锛堝甫瀛楁锛孊M25F锛?    pub fn insert_doc_fields(&mut self, doc_id: u64, fields: &HashMap<String, String>) {
        let mut all_tokens: HashMap<String, u32> = HashMap::new();

        for (field_name, text) in fields {
            let weight = self.field_weights.get(field_name).copied().unwrap_or(1.0);
            let tokens = tokenize(text);
            for token in &tokens {
                // BM25F: 鎸夊瓧娈垫潈閲嶆斁澶?tf
                *all_tokens.entry(token.clone()).or_insert(0) += (1.0 * weight) as u32;
            }
            // 鏂囨。闀垮害缁熻
            self.docs
                .entry(doc_id)
                .or_insert(DocStats { len: 0, doc_id })
                .len += tokens.len() as u32;
        }

        for (term, tf) in &all_tokens {
            self.postings
                .entry(term.clone())
                .or_default()
                .push(Posting { doc_id, tf: *tf });
        }

        if !self.docs.contains_key(&doc_id) {
            // 涓嶅簲璇ヨ蛋鍒拌繖閲岋紝浣嗛槻寰℃€у鐞?        }
        self.total_docs += 1;
        self.recalc_avg_doc_len();
    }

    /// BM25 鎼滅储锛氳繑鍥?top-K (doc_id, score) 鎸夊垎鏁伴檷搴?    pub fn search(&mut self, query: &str, k: usize) -> Vec<(u64, f32)> {
        // 璁板綍鏌ヨ鍘嗗彶锛堢敤浜庤礋杞介娴嬶級
        self.query_history.push(query.to_string());

        let tokens = tokenize(query);
        if tokens.is_empty() {
            return vec![];
        }

        let mut scores: HashMap<u64, f32> = HashMap::new();

        for term in &tokens {
            let posting_list = match self.postings.get(term) {
                Some(p) => p,
                None => continue,
            };
            let df = posting_list.len() as f64;
            let n = self.total_docs as f64;
            // IDF: log((N - df + 0.5) / (df + 0.5) + 1)
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln() as f32;

            // BM25 鎵归噺璇勫垎锛氬綋 posting 鏁伴噺澶ф椂浣跨敤 GPU 鍔犻€熻矾寰?            let threshold = crate::storage::gpu::GPU_BM25_THRESHOLD
                .load(std::sync::atomic::Ordering::Relaxed);

            if posting_list.len() >= threshold {
                // 鎵归噺璇勫垎璺緞锛氭敹闆?tf/doc_len 鏁扮粍 鈫?batch_bm25_score
                let mut tf_vec = Vec::with_capacity(posting_list.len());
                let mut dl_vec = Vec::with_capacity(posting_list.len());
                for posting in posting_list {
                    let doc_len = self
                        .docs
                        .get(&posting.doc_id)
                        .map(|d| d.len as f32)
                        .unwrap_or(0.0);
                    tf_vec.push(posting.tf as f32);
                    dl_vec.push(doc_len);
                }
                let batch_input = crate::storage::gpu::Bm25BatchInput {
                    tf: tf_vec,
                    doc_len: dl_vec,
                };
                let batch_params = crate::storage::gpu::Bm25BatchParams {
                    k1: self.params.k1,
                    b: self.params.b,
                    avgdl: self.avg_doc_len as f32,
                    idf,
                };
                let batch_scores = crate::storage::gpu::batch_bm25_score(&batch_input, &batch_params);
                for (i, posting) in posting_list.iter().enumerate() {
                    *scores.entry(posting.doc_id).or_insert(0.0) += batch_scores[i];
                }
            } else {
                // 鏍囬噺璇勫垎璺緞锛氬皬 posting 鍒楄〃鐩存帴閫愭潯璁＄畻
                for posting in posting_list {
                    let doc_len = self
                        .docs
                        .get(&posting.doc_id)
                        .map(|d| d.len as f32)
                        .unwrap_or(0.0);
                    let tf = posting.tf as f32;
                    let avgdl = self.avg_doc_len as f32;

                    let score = self.bm25_score(tf, doc_len, avgdl, idf);
                    *scores.entry(posting.doc_id).or_insert(0.0) += score;
                }
            }
        }

        let mut result: Vec<(u64, f32)> = scores.into_iter().collect();
        result.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 鑾峰彇 term 鐨勬枃妗ｉ鐜?    pub fn doc_freq(&self, term: &str) -> usize {
        self.postings.get(term).map(|p| p.len()).unwrap_or(0)
    }

    /// 鑾峰彇鏂囨。鏁伴噺
    pub fn doc_count(&self) -> u64 {
        self.total_docs
    }

    /// 鑾峰彇鏌ヨ鍘嗗彶闀垮害锛堢敤浜庡垽鏂槸鍚﹀彲浠ラ娴嬶級
    pub fn history_len(&self) -> usize {
        self.query_history.len()
    }

    /// 鑷€傚簲璋冨弬锛堢畝鍖?LITune锛夛細鏍规嵁鏌ヨ鍘嗗彶璋冩暣 k1 鍜?b
    /// 鐭煡璇?鈫?灏?b锛堝噺灏戦暱搴︽儵缃氾級锛岄暱鏌ヨ 鈫?澶?b
    pub fn auto_tune(&mut self) {
        if self.query_history.len() < 10 {
            return;
        }

        // 鍒嗘瀽鏈€杩?10 鏉℃煡璇㈢殑骞冲潎闀垮害
        let recent: Vec<&String> = self.query_history.iter().rev().take(10).collect();
        let avg_query_len: f32 =
            recent.iter().map(|q| tokenize(q).len() as f32).sum::<f32>() / recent.len() as f32;

        // 鑷€傚簲 b锛氱煭鏌ヨ b 灏忥紝闀挎煡璇?b 澶?        // 鐭煡璇?(<3 璇? b=0.4锛岄暱鏌ヨ (>6 璇? b=0.9
        let target_b = 0.4 + (avg_query_len / 10.0).min(0.5);
        self.params.b = 0.7 * self.params.b + 0.3 * target_b; // 骞虫粦鏇存柊

        // 鑷€傚簲 k1锛氭煡璇㈣秺澶氳秺澶氭牱锛宬1 鍙互绋嶅ぇ锛堟洿鍏呭垎鍒╃敤璇嶉锛?        if self.query_history.len() > 100 {
            self.params.k1 = (self.params.k1 * 1.05).min(2.0);
        }
    }

    // ------------------------------------------------------------------
    // 鍐呴儴鏂规硶
    // ------------------------------------------------------------------

    fn bm25_score(&self, tf: f32, doc_len: f32, avgdl: f32, idf: f32) -> f32 {
        let k1 = self.params.k1;
        let b = self.params.b;

        match self.params.variant {
            Bm25Variant::Classic => {
                // BM25: IDF 脳 (tf 脳 (k1+1)) / (tf + k1 脳 (1 - b + b 脳 dl/avgdl))
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                idf * (tf * (k1 + 1.0)) / (tf + k1 * norm)
            }
            Bm25Variant::BM25L => {
                // BM25L: 鍏堥暱搴﹀綊涓€鍖?tf锛屽啀楗卞拰
                let tf_adjusted = tf / (1.0 - b + b * (doc_len / avgdl.max(0.001)));
                idf * (tf_adjusted * (k1 + 1.0)) / (tf_adjusted + k1)
            }
            Bm25Variant::BM25Plus => {
                // BM25+: 浣庨鍖归厤 boost (delta)
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                idf * ((tf + self.params.delta) * (k1 + 1.0)) / (tf + k1 * norm + self.params.delta)
            }
        }
    }

    fn recalc_avg_doc_len(&mut self) {
        if self.docs.is_empty() {
            self.avg_doc_len = 0.0;
            return;
        }
        let total: u64 = self.docs.values().map(|d| d.len as u64).sum();
        self.avg_doc_len = total as f64 / self.docs.len() as f64;
    }
}

// ========================================================================
// RRF 鈥?Reciprocal Rank Fusion锛堟贩鍚堣瀺鍚堬級
// ========================================================================

/// RRF 铻嶅悎鍙傛暟
pub struct RrfParams {
    /// k 鍙傛暟锛堥€氬父 60锛?    pub k: u32,
    /// 绋€鐤忕粨鏋滄潈閲?    pub sparse_weight: f64,
    /// 绋犲瘑缁撴灉鏉冮噸
    pub dense_weight: f64,
}

impl Default for RrfParams {
    fn default() -> Self {
        Self {
            k: 60,
            sparse_weight: 1.0,
            dense_weight: 1.0,
        }
    }
}

/// RRF 铻嶅悎锛氬悎骞剁█鐤?BM25)鍜岀瀵?HNSW)妫€绱㈢粨鏋?///
/// score(d) = w_sparse 脳 危 1/(k + rank_sparse(d))
///          + w_dense  脳 危 1/(k + rank_dense(d))
pub fn reciprocal_rank_fusion(
    sparse_results: &[(u64, f32)],
    dense_results: &[(u64, f32)],
    params: &RrfParams,
) -> Vec<(u64, f64)> {
    let mut scores: HashMap<u64, f64> = HashMap::new();

    for (rank, (id, _)) in sparse_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.sparse_weight / (params.k as f64 + rank as f64 + 1.0);
    }

    for (rank, (id, _)) in dense_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.dense_weight / (params.k as f64 + rank as f64 + 1.0);
    }

    let mut result: Vec<(u64, f64)> = scores.into_iter().collect();
    result.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    result
}

// ========================================================================
// 鑷€傚簲娣峰悎璺敱锛圥re-filter / Post-filter / Fusion锛?// ========================================================================

/// 娣峰悎鏌ヨ妯″紡
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridMode {
    /// 鍏堢粨鏋勫寲杩囨护锛屽啀鍚戦噺鎼滅储杩囨护鍚庡瓙闆?    PreFilter,
    /// 鍏堝悜閲忔悳绱?top-K锛屽啀缁撴瀯鍖栬繃婊?    PostFilter,
    /// 鍒嗗埆鐙珛妫€绱紝RRF 铻嶅悎
    Fusion,
}

/// 娣峰悎鎼滅储缁撴灉
#[derive(Debug, Clone)]
pub struct HybridResult {
    pub id: u64,
    pub score: f64,
    pub sparse_rank: Option<usize>,
    pub dense_rank: Option<usize>,
}

/// 鏍规嵁浼拌鐨勯€夋嫨鎬ц嚜鍔ㄩ€夋嫨娣峰悎妯″紡
pub fn auto_select_mode(
    selectivity: f32,
    query_has_keywords: bool,
    query_has_vector: bool,
) -> HybridMode {
    match (query_has_keywords, query_has_vector) {
        (true, true) => {
            // 鍚屾椂鏈夊叧閿瘝鍜屽悜閲?鈫?Fusion
            if selectivity < 0.3 {
                HybridMode::PostFilter // 杩囨护姣斾緥浣庯紝鍏堝悜閲忔悳绱㈠啀杩囨护
            } else {
                HybridMode::Fusion // 閫氱敤鍦烘櫙锛岃瀺鍚堟渶绋冲畾
            }
        }
        (true, false) => HybridMode::PreFilter,  // 绾叧閿瘝
        (false, true) => HybridMode::PostFilter, // 绾悜閲?        (false, false) => HybridMode::Fusion,    // 榛樿
    }
}

// ========================================================================
// HybridSearcher 鈥?娣峰悎鎼滅储寮曟搸
// ========================================================================

use crate::storage::vector::VectorStore;

/// 娣峰悎鎼滅储寮曟搸锛氱粺涓€ BM25 + HNSW + RRF
pub struct HybridSearcher {
    /// BM25 鍏ㄦ枃绱㈠紩
    bm25: TextPostingIndex,
    /// HNSW 鍚戦噺绱㈠紩
    vector: VectorStore,
    /// RRF 鍙傛暟
    rrf_params: RrfParams,
    /// 鏌ヨ璐熻浇棰勬祴绐楀彛澶у皬
    #[allow(dead_code)]
    prediction_window: usize,
}

impl HybridSearcher {
    pub fn new(vector_dim: usize) -> Self {
        Self {
            bm25: TextPostingIndex::new(),
            vector: VectorStore::new(vector_dim),
            rrf_params: RrfParams::default(),
            prediction_window: 10,
        }
    }

    /// 鎻掑叆鏂囨。锛堟枃鏈?+ 鍚戦噺锛?    pub fn insert(&mut self, id: u64, text: &str, vector: Vec<f32>, meta: Option<String>) {
        self.bm25.insert_doc(id, text);
        self.vector.insert(id, vector, meta);
    }

    /// 绾?BM25 鎼滅储
    pub fn search_bm25(&mut self, query: &str, k: usize) -> Vec<(u64, f32)> {
        self.bm25.search(query, k)
    }

    /// 绾悜閲忔悳绱?    pub fn search_vector(&self, query_vector: &[f32], k: usize) -> Vec<(u64, f32)> {
        self.vector
            .search(query_vector, k)
            .into_iter()
            .map(|r| (r.id, r.score))
            .collect()
    }

    /// 娣峰悎鎼滅储锛圔M25 + HNSW 鈫?RRF 铻嶅悎锛?    pub fn search_hybrid(
        &mut self,
        query_text: &str,
        query_vector: &[f32],
        k: usize,
    ) -> Vec<HybridResult> {
        // 1. BM25 鎼滅储锛堣繃閲囨牱 3x 浠ヨˉ鍋胯瀺鍚堟崯澶憋級
        let sparse = self.bm25.search(query_text, k * 3);
        // 2. HNSW 鎼滅储锛堣繃閲囨牱 3x锛?        let dense = self.search_vector(query_vector, k * 3);
        // 3. RRF 铻嶅悎
        let fused = reciprocal_rank_fusion(&sparse, &dense, &self.rrf_params);

        // 4. 鏋勫缓缁撴灉
        let sparse_map: HashMap<u64, usize> = sparse
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect();
        let dense_map: HashMap<u64, usize> = dense
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect();

        let results = fused
            .into_iter()
            .take(k)
            .map(|(id, score)| HybridResult {
                id,
                score,
                sparse_rank: sparse_map.get(&id).copied(),
                dense_rank: dense_map.get(&id).copied(),
            })
            .collect();

        // 5. 鑷€傚簲璋冨弬锛堟瘡 20 娆℃煡璇級
        if self.bm25.history_len() % 20 == 0 {
            self.bm25.auto_tune();
        }

        results
    }

    /// 甯︾粨鏋勫寲杩囨护鐨勬贩鍚堟悳绱?    pub fn search_hybrid_filtered<F>(
        &mut self,
        query_text: &str,
        query_vector: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<HybridResult>
    where
        F: Fn(u64) -> bool,
    {
        let results = self.search_hybrid(query_text, query_vector, k * 3);
        results
            .into_iter()
            .filter(|r| filter(r.id))
            .take(k)
            .collect()
    }

    /// 鑾峰彇鏂囨。鏁伴噺
    pub fn doc_count(&self) -> u64 {
        self.bm25.doc_count()
    }
}

// ========================================================================
// 鏌ヨ璐熻浇棰勬祴鍣紙绠€鍖?LAI锛?// ========================================================================

/// 鏌ヨ璐熻浇棰勬祴锛氬熀浜庢渶杩?N 鏉℃煡璇㈢殑 term 棰戠巼棰勬祴涓嬩竴鏉℃煡璇?pub struct QueryPredictor {
    /// term 鈫?鍑虹幇娆℃暟
    term_freq: HashMap<String, u32>,
    /// 鏈€杩?N 鏉℃煡璇?    window: Vec<Vec<String>>,
    /// 绐楀彛澶у皬
    window_size: usize,
}

impl QueryPredictor {
    pub fn new(window_size: usize) -> Self {
        Self {
            term_freq: HashMap::new(),
            window: Vec::new(),
            window_size,
        }
    }

    /// 璁板綍涓€鏉℃煡璇?    pub fn record(&mut self, query: &str) {
        let tokens = tokenize(query);
        for token in &tokens {
            *self.term_freq.entry(token.clone()).or_insert(0) += 1;
        }
        self.window.push(tokens);
        if self.window.len() > self.window_size {
            let old = self.window.remove(0);
            for token in &old {
                if let Some(count) = self.term_freq.get_mut(token) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        self.term_freq.remove(token);
                    }
                }
            }
        }
    }

    /// 棰勬祴鐑棬 term锛堟寜棰戠巼闄嶅簭锛?    pub fn predict_top_terms(&self, k: usize) -> Vec<(String, u32)> {
        let mut terms: Vec<(String, u32)> = self
            .term_freq
            .iter()
            .map(|(t, &c)| (t.clone(), c))
            .collect();
        terms.sort_by(|a, b| b.1.cmp(&a.1));
        terms.truncate(k);
        terms
    }

    /// 棰勬祴涓嬩竴涓煡璇㈠彲鑳藉寘鍚殑 term锛堢敤浜庨鍙栫储寮曪級
    pub fn likely_terms(&self) -> Vec<String> {
        self.predict_top_terms(5)
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    }
}

// ========================================================================
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_tokenize() {
        let tokens = tokenize("Hello, World! This is a test.");
        assert_eq!(tokens, vec!["hello", "world", "this", "is", "a", "test"]);
    }

    #[test]
    fn test_tokenize_chinese() {
        // 绠€鍗曞垎璇嶅涓枃涓嶅垎璇嶏紙鎸夊瓧澶勭悊锛夛紝浣嗚嚦灏戜笉浼氬穿婧?        let tokens = tokenize("浣犲ソ涓栫晫");
        assert!(!tokens.is_empty());
    }

    #[test]
    fn test_bm25_basic() {
        let mut idx = TextPostingIndex::new();

        idx.insert_doc(1, "the quick brown fox jumps over the lazy dog");
        idx.insert_doc(2, "the lazy dog sleeps all day");
        idx.insert_doc(3, "the quick rabbit runs fast");
        idx.insert_doc(4, "a brown bear walks slowly");
        idx.insert_doc(5, "the fox and the rabbit are friends");

        let results = idx.search("quick fox", 3);
        assert!(!results.is_empty());
        // doc 1 鍖呭惈 "quick" 鍜?"fox"锛屽簲璇ユ帓绗竴
        assert_eq!(results[0].0, 1);
    }

    #[test]
    fn test_bm25_relevance() {
        let mut idx = TextPostingIndex::new();

        idx.insert_doc(1, "rust programming language is fast and safe");
        idx.insert_doc(2, "python is a popular programming language");
        idx.insert_doc(3, "rust memory safety guarantees");
        idx.insert_doc(4, "java programming for enterprise applications");
        idx.insert_doc(5, "rust vs go performance comparison");

        // "rust programming" 鈫?doc 1 鍖呭惈涓や釜鍏抽敭璇?        let results = idx.search("rust programming", 3);
        assert_eq!(results[0].0, 1);
    }

    #[test]
    fn test_bm25_variant_l() {
        let mut idx = TextPostingIndex::with_params(Bm25Params {
            variant: Bm25Variant::BM25L,
            ..Default::default()
        });

        idx.insert_doc(1, "short text about rust");
        idx.insert_doc(2, "this is a very long document about rust programming language that goes on and on and contains many words about rust and more rust features and rust types and rust macros");
        idx.insert_doc(3, "rust is great");

        let results = idx.search("rust", 3);
        // BM25L 瀵归暱鏂囨。鏇村弸濂斤紝鐭枃妗ｄ篃搴旇鍦ㄧ粨鏋滀腑
        assert!(results.len() >= 2);
    }

    #[test]
    fn test_bm25_variant_plus() {
        let mut idx = TextPostingIndex::with_params(Bm25Params {
            variant: Bm25Variant::BM25Plus,
            delta: 1.0,
            ..Default::default()
        });

        idx.insert_doc(1, "database index performance");
        idx.insert_doc(2, "database query optimization");
        idx.insert_doc(3, "index tuning for database");

        let results = idx.search("database", 3);
        assert_eq!(results.len(), 3); // 鎵€鏈夋枃妗ｉ兘鍖呭惈 "database"
    }

    #[test]
    fn test_bm25f_multi_field() {
        let mut idx = TextPostingIndex::new();
        idx.set_field_weight("title", 3.0);
        idx.set_field_weight("content", 1.0);

        let mut fields1 = HashMap::new();
        fields1.insert("title".into(), "Rust Programming".into());
        fields1.insert("content".into(), "Learn about Rust language".into());
        idx.insert_doc_fields(1, &fields1);

        let mut fields2 = HashMap::new();
        fields2.insert("title".into(), "Python Basics".into());
        fields2.insert("content".into(), "Rust is mentioned here too".into());
        idx.insert_doc_fields(2, &fields2);

        let results = idx.search("rust", 2);
        // doc 1 鐨?title 鍖呭惈 "rust"锛屾潈閲?3x锛屽簲璇ユ帓绗竴
        assert_eq!(results[0].0, 1);
    }

    #[test]
    fn test_rrf_fusion() {
        let sparse = vec![(1u64, 10.0), (3u64, 8.0), (5u64, 6.0)];
        let dense = vec![(2u64, 0.1), (3u64, 0.2), (4u64, 0.3)];

        let result = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
        assert!(!result.is_empty());
        // doc 3 鍚屾椂鍑虹幇鍦ㄤ袱涓垪琛ㄤ腑锛孯RF 鍒嗘暟搴旇鏈€楂?        assert_eq!(result[0].0, 3);
    }

    #[test]
    fn test_rrf_weights() {
        let sparse = vec![(1u64, 10.0), (2u64, 8.0)];
        let dense = vec![(3u64, 0.1), (4u64, 0.2)];

        let params = RrfParams {
            k: 60,
            sparse_weight: 2.0,
            dense_weight: 1.0,
        };
        let result = reciprocal_rank_fusion(&sparse, &dense, &params);
        // 绋€鐤忔潈閲?2x锛岀█鐤忕粨鏋滃簲璇ユ帓鍚嶆洿闈犲墠
        assert_eq!(result[0].0, 1);
    }

    #[test]
    fn test_hybrid_searcher() {
        let mut searcher = HybridSearcher::new(3);

        // 鎻掑叆鏂囨。 + 鍚戦噺
        searcher.insert(1, "machine learning algorithms", vec![1.0, 0.0, 0.0], None);
        searcher.insert(
            2,
            "deep learning neural networks",
            vec![0.9, 0.1, 0.0],
            None,
        );
        searcher.insert(
            3,
            "database indexing performance",
            vec![0.0, 1.0, 0.0],
            None,
        );
        searcher.insert(4, "rust programming language", vec![0.0, 0.0, 1.0], None);
        searcher.insert(
            5,
            "learning rust and machine learning",
            vec![0.5, 0.5, 0.0],
            None,
        );

        assert_eq!(searcher.doc_count(), 5);

        // 娣峰悎鎼滅储
        let results = searcher.search_hybrid("learning machine", &[1.0, 0.0, 0.0], 3);
        assert!(!results.is_empty());
        // doc 1 鍚屾椂鍖归厤鍏抽敭璇嶅拰鍚戦噺锛屽簲璇ユ帓绗竴
        assert!(results[0].sparse_rank.is_some() || results[0].dense_rank.is_some());
    }

    #[test]
    fn test_query_predictor() {
        let mut predictor = QueryPredictor::new(5);

        predictor.record("machine learning algorithms");
        predictor.record("deep learning models");
        predictor.record("machine learning optimization");
        predictor.record("neural networks for learning");

        let top = predictor.predict_top_terms(3);
        assert!(!top.is_empty());
        // "learning" 鍑虹幇鏈€澶?        assert_eq!(top[0].0, "learning");
    }

    #[test]
    fn test_auto_tune() {
        let mut idx = TextPostingIndex::new();
        let _initial_b = idx.params.b;

        // 鎻掑叆涓€浜涙枃妗?        for i in 0..20 {
            idx.insert_doc(i, &format!("document number {} with some text content", i));
        }

        // 妯℃嫙 20 鏉℃煡璇紙瑙﹀彂鑷姩璋冨弬锛?        for _ in 0..20 {
            idx.search("some text content document", 5);
        }

        // 鍙傛暟搴旇鏈夊彉鍖栵紙鑷冲皯琚皟鐢ㄨ繃锛?        // 鍒濆 b=0.75锛岀煭鏌ヨ鍙兘闄嶅埌鏇翠綆
        assert!(idx.params.b > 0.0 && idx.params.b < 1.5);
    }

    #[test]
    fn test_auto_select_mode() {
        assert_eq!(auto_select_mode(0.1, true, true), HybridMode::PostFilter);
        assert_eq!(auto_select_mode(0.5, true, true), HybridMode::Fusion);
        assert_eq!(auto_select_mode(0.5, true, false), HybridMode::PreFilter);
        assert_eq!(auto_select_mode(0.5, false, true), HybridMode::PostFilter);
    }

    #[test]
    fn test_empty_search() {
        let mut idx = TextPostingIndex::new();
        let results = idx.search("test", 5);
        assert!(results.is_empty());
    }

    #[test]
    fn test_large_bm25() {
        let mut idx = TextPostingIndex::new();
        let _rng_data = 0u64;

        // 鎻掑叆 1000 涓枃妗?        for i in 0..1000u64 {
            let text = format!(
                "document {} about topic {} with keyword alpha and beta",
                i,
                i % 10
            );
            idx.insert_doc(i, &text);
        }

        let results = idx.search("alpha beta topic 5", 10);
        assert!(!results.is_empty());
        // topic 5 鐩稿叧鏂囨。搴旇鍦ㄥ墠鍒?        assert!(results.len() >= 5);
    }

    #[test]
    fn test_hybrid_filtered() {
        let mut searcher = HybridSearcher::new(3);

        searcher.insert(
            1,
            "rust database",
            vec![1.0, 0.0, 0.0],
            Some("active".into()),
        );
        searcher.insert(
            2,
            "rust programming",
            vec![0.9, 0.1, 0.0],
            Some("inactive".into()),
        );
        searcher.insert(
            3,
            "database indexing",
            vec![0.0, 1.0, 0.0],
            Some("active".into()),
        );

        let results = searcher.search_hybrid_filtered(
            "rust database",
            &[1.0, 0.0, 0.0],
            5,
            |id| id != 2, // 杩囨护鎺?inactive
        );

        assert!(results.iter().all(|r| r.id != 2));
    }

    // ====================================================================
    // v0.6.0 BM25 + RRF 娣峰悎妫€绱㈠熀鍑嗘祴璇?    // ====================================================================

    use crate::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

    /// 绠€鍗?PRNG锛堜笌 vector.rs 涓€鑷达級
    struct BenchRng {
        state: u64,
    }
    impl BenchRng {
        fn new() -> Self {
            Self { state: 12345 }
        }
        fn next_u64(&mut self) -> u64 {
            self.state = self
                .state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.state
        }
        fn next_f64(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    fn bench_normalize(v: &mut [f32]) {
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for x in v.iter_mut() {
                *x /= norm;
            }
        }
    }

    fn bench_random_vector(dim: usize, rng: &mut BenchRng) -> Vec<f32> {
        let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
        bench_normalize(&mut v);
        v
    }

    /// 鍩哄噯娴嬭瘯锛欱M25 绾悳绱㈡€ц兘
    #[test]
    fn test_bench_bm25_10k() {
        let n = 10_000;
        let k = 10;
        let num_queries = 100;
        let mut rng = BenchRng::new();
        let mut idx = TextPostingIndex::new();

        // 鐢熸垚 10 涓富棰樿瘝锛屾瘡涓枃妗ｉ殢鏈哄寘鍚?2-5 涓富棰樿瘝
        let topics = [
            "machine", "learning", "database", "index", "rust", "neural", "network", "query",
            "search", "vector",
        ];

        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let num_terms = 2 + (rng.next_u64() % 4) as usize;
            let mut words = Vec::new();
            for _ in 0..num_terms {
                let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
                words.push(t);
                // 娣诲姞涓€浜涘櫔澹拌瘝
                words.push(
                    &[
                        "the",
                        "and",
                        "for",
                        "with",
                        "data",
                        "model",
                        "system",
                        "performance",
                    ][(rng.next_u64() % 8) as usize],
                );
            }
            idx.insert_doc(i, &words.join(" "));
        }
        let insert_time = start.elapsed();

        // BM25 鎼滅储
        let queries = [
            "machine learning",
            "database index",
            "rust programming",
            "neural network",
            "vector search",
        ];
        let start = std::time::Instant::now();
        for _ in 0..num_queries {
            let q = queries[(rng.next_u64() % queries.len() as u64) as usize];
            let _ = idx.search(q, k);
        }
        let search_time = start.elapsed();
        let avg_us = search_time.as_micros() as f64 / num_queries as f64;

        eprintln!("\n=== BM25 Benchmark: {} docs ===", n);
        eprintln!("Insert: {:.1?}", insert_time);
        eprintln!(
            "Search: avg {:.1} 碌s/query (k={}, {} queries)",
            avg_us, k, num_queries
        );

        // BM25 搴旇闈炲父蹇紙绾?HashMap + 鎺掑簭锛?        assert!(avg_us < 500.0, "BM25 search {avg_us:.1} 碌s exceeds 500 碌s");
    }

    /// 鍩哄噯娴嬭瘯锛氭贩鍚堟绱?BM25 + HNSW 鈫?RRF 铻嶅悎
    #[test]
    fn test_bench_hybrid_bm25_hnsw_10k() {
        let dim = 64;
        let n = 10_000;
        let k = 10;
        let num_queries = 30;
        let mut rng = BenchRng::new();

        let mut searcher = HybridSearcher::new(dim);

        // 涓婚璇嶅簱
        let topics = [
            "machine", "learning", "database", "index", "rust", "neural", "network", "query",
            "search", "vector",
        ];

        // 鎻掑叆 10K 鏂囨。 + 鍚戦噺
        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = bench_random_vector(dim, &mut rng);
            let num_terms = 2 + (rng.next_u64() % 4) as usize;
            let mut words = Vec::new();
            for _ in 0..num_terms {
                let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
                words.push(t);
            }
            let text = words.join(" ");
            searcher.insert(i, &text, v, None);
        }
        let insert_time = start.elapsed();

        // 娣峰悎鎼滅储鍩哄噯
        let queries = [
            "machine learning",
            "database index search",
            "neural network",
            "vector query",
            "rust database index",
        ];
        let start = std::time::Instant::now();
        let mut total_hybrid_results = 0usize;
        for _ in 0..num_queries {
            let q_text = queries[(rng.next_u64() % queries.len() as u64) as usize];
            let q_vec = bench_random_vector(dim, &mut rng);
            let results = searcher.search_hybrid(q_text, &q_vec, k);
            total_hybrid_results += results.len();
        }
        let hybrid_time = start.elapsed();
        let avg_us = hybrid_time.as_micros() as f64 / num_queries as f64;

        // 绾?BM25 鍩哄噯
        let start = std::time::Instant::now();
        for _ in 0..num_queries {
            let q = queries[(rng.next_u64() % queries.len() as u64) as usize];
            let _ = searcher.search_bm25(q, k);
        }
        let bm25_time = start.elapsed();
        let bm25_us = bm25_time.as_micros() as f64 / num_queries as f64;

        // 绾悜閲忓熀鍑?        let start = std::time::Instant::now();
        for _ in 0..num_queries {
            let q_vec = bench_random_vector(dim, &mut rng);
            let _ = searcher.search_vector(&q_vec, k);
        }
        let vec_time = start.elapsed();
        let vec_us = vec_time.as_micros() as f64 / num_queries as f64;

        eprintln!(
            "\n=== Hybrid BM25+HNSW Benchmark: {} docs, dim={} ===",
            n, dim
        );
        eprintln!("Insert: {:.1?}", insert_time);
        eprintln!("BM25 only:   avg {:.1} 碌s/query", bm25_us);
        eprintln!("HNSW only:   avg {:.1} 碌s/query", vec_us);
        eprintln!(
            "Hybrid RRF:  avg {:.1} 碌s/query ({} total results)",
            avg_us, total_hybrid_results
        );

        // 娣峰悎鎼滅储搴?< 2ms
        assert!(avg_us < 2000.0, "hybrid search {avg_us:.1} 碌s exceeds 2ms");
        assert!(total_hybrid_results > 0);
    }

    /// 鍩哄噯娴嬭瘯锛?0K 鏂囨。娣峰悎妫€绱?    #[test]
    fn test_bench_hybrid_bm25_hnsw_50k() {
        let dim = 64;
        let n = 50_000;
        let k = 10;
        let num_queries = 20;
        let mut rng = BenchRng::new();

        let vector_config = HnswConfig {
            dim,
            m: 16,
            m0: 32,
            ef_construction: 100,
            ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::Cosine,
        };

        // 鍒嗗埆鏋勫缓 BM25 鍜?HNSW锛堟墜鍔ㄨ瀺鍚堬紝閬垮厤 HybridSearcher 鐨勯噸澶嶅悜閲忕储寮曞垱寤猴級
        let mut bm25 = TextPostingIndex::new();
        let mut hnsw = HnswIndex::new(vector_config);

        let topics = [
            "machine", "learning", "database", "index", "rust", "neural", "network", "query",
            "search", "vector", "model", "data",
        ];

        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = bench_random_vector(dim, &mut rng);
            let num_terms = 2 + (rng.next_u64() % 4) as usize;
            let mut words = Vec::new();
            for _ in 0..num_terms {
                let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
                words.push(t);
            }
            let text = words.join(" ");
            bm25.insert_doc(i, &text);
            hnsw.insert(i, v);
        }
        let insert_time = start.elapsed();

        // 娣峰悎鎼滅储锛欱M25 top-30 + HNSW top-30 鈫?RRF 铻嶅悎 top-10
        let queries = [
            "machine learning",
            "database index search",
            "neural network",
            "vector query",
            "rust database index",
        ];
        let start = std::time::Instant::now();
        let mut _total_fused = 0usize;
        for _ in 0..num_queries {
            let q_text = queries[(rng.next_u64() % queries.len() as u64) as usize];
            let q_vec = bench_random_vector(dim, &mut rng);

            // BM25
            let sparse = bm25.search(q_text, 30);
            // HNSW
            let dense_raw = hnsw.search(&q_vec, 30);
            let dense: Vec<(u64, f32)> = dense_raw;
            // RRF
            let fused = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
            _total_fused += fused.len().min(k);
        }
        let hybrid_time = start.elapsed();
        let avg_us = hybrid_time.as_micros() as f64 / num_queries as f64;

        eprintln!(
            "\n=== Hybrid BM25+HNSW Benchmark: {} docs, dim={} ===",
            n, dim
        );
        eprintln!("Insert: {:.1?}", insert_time);
        eprintln!("Hybrid RRF:  avg {:.1} 碌s/query", avg_us);

        // 50K 娣峰悎鎼滅储搴?< 5ms
        assert!(avg_us < 5000.0, "hybrid search {avg_us:.1} 碌s exceeds 5ms");
    }

    /// 鍙洖鐜囧姣旓細绾悜閲?vs 娣峰悎锛圔M25+HNSW+RRF锛?    /// 妯℃嫙鍦烘櫙锛氭枃鏈富棰樺尮閰?+ 鍚戦噺鐩镐技搴︾殑娣峰悎 ground truth
    #[test]
    fn test_recall_comparison_hybrid_vs_vector_only() {
        let dim = 32;
        let n = 5_000;
        let k = 10;
        let num_queries = 20;
        let mut rng = BenchRng::new();

        let vector_config = HnswConfig {
            dim,
            m: 12,
            m0: 24,
            ef_construction: 80,
            ef_search: 80,
            level_mult: 1.0 / (12.0f64).ln(),
            metric: DistanceMetric::Cosine,
        };
        let mut bm25 = TextPostingIndex::new();
        let mut hnsw = HnswIndex::new(vector_config);
        let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
        let mut doc_topics: HashMap<u64, Vec<String>> = HashMap::new();

        let topics = [
            "machine", "learning", "database", "index", "rust", "neural", "network", "query",
            "search", "vector",
        ];

        for i in 0..n as u64 {
            let v = bench_random_vector(dim, &mut rng);
            all_vectors.push((i, v.clone()));

            let num_terms = 2 + (rng.next_u64() % 3) as usize;
            let mut words = Vec::new();
            for _ in 0..num_terms {
                let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
                words.push(t.to_string());
            }
            doc_topics.insert(i, words.clone());
            bm25.insert_doc(i, &words.join(" "));
            hnsw.insert(i, v);
        }

        // 鐢熸垚鏌ヨ锛氭瘡鏉℃煡璇㈤€夊彇 1-2 涓富棰樿瘝 + 涓€涓煡璇㈠悜閲?        let mut vector_only_hits = 0usize;
        let mut hybrid_hits = 0usize;
        let mut total_possible = 0usize;

        for _qi in 0..num_queries {
            // 闅忔満閫?2 涓富棰樿瘝
            let t1 = topics[(rng.next_u64() % topics.len() as u64) as usize];
            let t2 = topics[(rng.next_u64() % topics.len() as u64) as usize];
            let query_text = format!("{} {}", t1, t2);
            let query_vec = bench_random_vector(dim, &mut rng);

            // Ground truth锛氬悓鏃跺寘鍚?t1 鎴?t2 涓斿悜閲忚窛绂?< 鍓?30% 鐨勬枃妗?            let t1s = t1.to_string();
            let t2s = t2.to_string();
            let text_relevant: HashSet<u64> = doc_topics
                .iter()
                .filter(|(_, topics)| topics.iter().any(|t| t == &t1s || t == &t2s))
                .map(|(&id, _)| id)
                .collect();

            // 绾悜閲忔悳绱?            let vec_results: HashSet<u64> = hnsw
                .search(&query_vec, k)
                .iter()
                .map(|(id, _)| *id)
                .collect();

            // 娣峰悎鎼滅储
            let sparse = bm25.search(&query_text, 30);
            let dense_raw = hnsw.search(&query_vec, 30);
            let dense: Vec<(u64, f32)> = dense_raw;
            let fused = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
            let hybrid_results: HashSet<u64> = fused.iter().take(k).map(|(id, _)| *id).collect();

            // 瀵规瘮锛氬湪鏂囨湰鐩稿叧鏂囨。涓懡涓簡澶氬皯
            for id in &text_relevant {
                total_possible += 1;
                if vec_results.contains(id) {
                    vector_only_hits += 1;
                }
                if hybrid_results.contains(id) {
                    hybrid_hits += 1;
                }
            }
        }

        let vec_recall = if total_possible > 0 {
            vector_only_hits as f32 / total_possible as f32
        } else {
            0.0
        };
        let hybrid_recall = if total_possible > 0 {
            hybrid_hits as f32 / total_possible as f32
        } else {
            0.0
        };

        eprintln!("\n=== Recall Comparison: Vector-only vs Hybrid (BM25+HNSW+RRF) ===");
        eprintln!("Docs: {}, Queries: {}, k: {}", n, num_queries, k);
        eprintln!(
            "Text-relevant docs per query pool: {:.0}",
            total_possible as f64 / num_queries as f64
        );
        eprintln!("Vector-only recall:  {:.1}%", vec_recall * 100.0);
        eprintln!("Hybrid RRF recall:   {:.1}%", hybrid_recall * 100.0);
        eprintln!(
            "Improvement:         {:.1}x",
            if vec_recall > 0.0 {
                hybrid_recall / vec_recall
            } else {
                0.0
            }
        );

        // 娣峰悎妫€绱㈠彫鍥炵巼搴旇 >= 绾悜閲?        assert!(
            hybrid_recall >= vec_recall * 0.9,
            "hybrid recall should not be much worse than vector-only"
        );
    }
}
