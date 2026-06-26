/// BM25 鍊掓帓绱㈠紩鏍稿績瀹炵幇
///
/// 鍖呭惈锛?/// - TextPostingIndex: 鍏ㄦ枃鍊掓帓绱㈠紩 + BM25 璇勫垎寮曟搸
/// - Bm25Params/Bm25Variant: BM25 鍙傛暟鍜屽彉浣?/// - Posting/DocStats: 鍐呴儴鏁版嵁缁撴瀯
///
/// 鏀寔涓夌 BM25 鍙樹綋锛?/// - Classic: 缁忓吀 Okapi BM25
/// - BM25L: 鍏堥暱搴﹀綊涓€鍖?tf锛屽啀楗卞拰
/// - BM25+: 浣庨鍖归厤 boost
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Mutex;

use super::super::tokenizer::tokenize;

// ========================================================================
// 鍐呴儴鏁版嵁缁撴瀯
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
    /// token 鏁伴噺
    len: u32,
    #[allow(dead_code)]
    doc_id: u64,
}

// ========================================================================
// BM25 鍙傛暟閰嶇疆
// ========================================================================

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

// ========================================================================
// TextPostingIndex 鈥?BM25 鍊掓帓绱㈠紩
// ========================================================================

/// 鍏ㄦ枃鍊掓帓绱㈠紩 + BM25 璇勫垎寮曟搸
pub struct TextPostingIndex {
    /// term 鈫?Posting 鍒楄〃锛堟寜 doc_id 鎺掑簭锛?    postings: HashMap<String, Vec<Posting>>,
    /// 鏂囨。 ID 鈫?鏂囨。缁熻
    docs: HashMap<u64, DocStats>,
    /// 鎬绘枃妗ｆ暟
    total_docs: u64,
    /// 鎵€鏈夋枃妗?token 鎬婚暱搴︼紙鐢ㄤ簬澧為噺鏇存柊 avg_doc_len锛?    total_doc_len: u64,
    /// 骞冲潎鏂囨。闀垮害
    avg_doc_len: f64,
    /// BM25 鍙傛暟锛堝彲鑷€傚簲璋冩暣锛?    pub(crate) params: Bm25Params,
    /// 鏌ヨ鍘嗗彶锛堢敤浜庤礋杞介娴?/ LAI锛夛紝鐢?Mutex 瀹炵幇鍐呴儴鍙彉鎬?    query_history: Mutex<Vec<String>>,
    /// 瀛楁鏉冮噸锛圔M25F锛?    field_weights: HashMap<String, f32>,
}

impl TextPostingIndex {
    /// 鍒涘缓鏂扮殑绌虹储寮?    pub fn new() -> Self {
        Self {
            postings: HashMap::new(),
            docs: HashMap::new(),
            total_docs: 0,
            total_doc_len: 0,
            avg_doc_len: 0.0,
            params: Bm25Params::default(),
            query_history: Mutex::new(Vec::new()),
            field_weights: HashMap::new(),
        }
    }

    /// 浣跨敤鎸囧畾鍙傛暟鍒涘缓绱㈠紩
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
        // 妫€娴嬮噸澶?doc_id锛岄槻姝㈢储寮曟暟鎹闈欓粯姹℃煋
        if self.docs.contains_key(&doc_id) {
            return;
        }

        // 鏇存柊鍏辩幇缁熻锛堢敤浜庤嚜閫傚簲鍒嗚瘝锛?        super::super::tokenizer::feed_text_to_tokenizer(text);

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
        self.total_doc_len += doc_len as u64;
        self.avg_doc_len = if self.total_docs > 0 { self.total_doc_len as f64 / self.total_docs as f64 } else { 0.0 };
    }

    /// 浠庣储寮曚腑绉婚櫎鏂囨。
    ///
    /// 閬嶅巻鎵€鏈?posting 鍒楄〃锛屽垹闄ゅ睘浜庤鏂囨。鐨勬潯鐩?    pub fn remove_doc(&mut self, doc_id: u64) {
        if self.docs.remove(&doc_id).is_none() {
            return;
        }
        // 浠?posting 鍒楄〃涓Щ闄よ鏂囨。鐨勬潯鐩?        for postings in self.postings.values_mut() {
            postings.retain(|p| p.doc_id != doc_id);
        }
        // 娓呯悊绌虹殑 term
        self.postings.retain(|_, v| !v.is_empty());
        self.total_docs = self.total_docs.saturating_sub(1);
        self.avg_doc_len = if self.total_docs > 0 { self.total_doc_len as f64 / self.total_docs as f64 } else { 0.0 };
    }

    /// 鎻掑叆鏂囨。锛堝甫瀛楁锛孊M25F锛?    pub fn insert_doc_fields(&mut self, doc_id: u64, fields: &HashMap<String, String>) {
        // 妫€娴嬮噸澶?doc_id锛岄槻姝?posting 鍒楄〃琚潤榛樻薄鏌?        if self.docs.contains_key(&doc_id) {
            return;
        }

        let mut all_tokens: HashMap<String, f32> = HashMap::new();

        for (field_name, text) in fields {
            let weight = self.field_weights.get(field_name).copied().unwrap_or(1.0);
            let tokens = tokenize(text);
            for token in &tokens {
                // BM25F: 鎸夊瓧娈垫潈閲嶇缉鏀?tf锛堟诞鐐圭疮鍔犻伩鍏嶆埅鏂級
                *all_tokens.entry(token.clone()).or_insert(0.0) += weight;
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
                .push(Posting { doc_id, tf: tf.round().max(1.0) as u32 });
        }

        // 浠呭湪鏂版枃妗ｆ椂鏇存柊璁℃暟锛坉ocs.entry().or_insert 宸插湪涓婃柟澶勭悊锛?        if self.docs.get(&doc_id).map_or(true, |d| d.len == 0) {
            // 棣栨鎻掑叆鏃?docs 宸插湪涓婃柟 or_insert 涓垱寤猴紝total_docs 鍙涓€娆?        }
        // 浣跨敤 docs.len() 纭繚 total_docs 涓庡疄闄呮枃妗ｆ暟涓€鑷?        self.total_docs = self.docs.len() as u64;
        // 澧為噺鏇存柊 total_doc_len 鍜?avg_doc_len
        self.total_doc_len = self.docs.values().map(|d| d.len as u64).sum();
        self.avg_doc_len = if self.total_docs > 0 { self.total_doc_len as f64 / self.total_docs as f64 } else { 0.0 };
    }

    /// BM25 鎼滅储锛氳繑鍥?top-K (doc_id, score) 鎸夊垎鏁伴檷搴?    pub fn search(&self, query: &str, k: usize) -> Vec<(u64, f32)> {
        // 璁板綍鏌ヨ鍘嗗彶锛堢敤浜庤礋杞介娴嬶級锛屼繚鐣欐渶杩?1000 鏉?        const MAX_QUERY_HISTORY: usize = 1000;
        {
            let mut history = self.query_history.lock().unwrap();
            if history.len() >= MAX_QUERY_HISTORY {
                let drain_count = history.len() - MAX_QUERY_HISTORY + 1;
                history.drain(0..drain_count);
            }
            history.push(query.to_string());
        }

        let tokens = tokenize(query);
        if tokens.is_empty() {
            return vec![];
        }

        // 鍘婚噸锛欱M25 涓瘡涓?query term 鍙簲璁′竴娆?        let mut seen = std::collections::HashSet::new();
        let tokens: Vec<String> = tokens.into_iter().filter(|t| seen.insert(t.clone())).collect();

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

            // BM25 鎵归噺璇勫垎锛氬綋 posting 鏁伴噺澶ф椂浣跨敤 GPU 鍔犻€熻矾寰?            // 娉ㄦ剰锛欸PU 璺緞褰撳墠浠呮敮鎸?Classic BM25锛岄潪 Classic 鍙樹綋璧版爣閲忚矾寰勪繚璇佽瘎鍒嗕竴鑷存€?            let threshold = crate::storage::gpu::GPU_BM25_THRESHOLD
                .load(std::sync::atomic::Ordering::Relaxed);

            if posting_list.len() >= threshold && self.params.variant == Bm25Variant::Classic {
                // 鎵归噺璇勫垎璺緞锛氭敹闆?tf/doc_len 鏁扮粍 鈫?batch_bm25_score
                let mut tf_vec = Vec::with_capacity(posting_list.len());
                let mut dl_vec = Vec::with_capacity(posting_list.len());
                let mut valid_postings: Vec<&Posting> = Vec::with_capacity(posting_list.len());
                for posting in posting_list {
                    let doc_len = match self.docs.get(&posting.doc_id) {
                        Some(d) => d.len as f32,
                        None => continue,
                    };
                    tf_vec.push(posting.tf as f32);
                    dl_vec.push(doc_len);
                    valid_postings.push(posting);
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
                for (i, posting) in valid_postings.iter().enumerate() {
                    *scores.entry(posting.doc_id).or_insert(0.0) += batch_scores[i];
                }
            } else {
                // 鏍囬噺璇勫垎璺緞锛氬皬 posting 鍒楄〃鐩存帴閫愭潯璁＄畻
                for posting in posting_list {
                    let doc_len = match self.docs.get(&posting.doc_id) {
                        Some(d) => d.len as f32,
                        None => continue,
                    };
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
        self.query_history.lock().unwrap().len()
    }

    /// 鑷€傚簲璋冨弬锛堢畝鍖?LITune锛夛細鏍规嵁鏌ヨ鍘嗗彶璋冩暣 k1 鍜?b
    /// 鐭煡璇?鈫?灏?b锛堝噺灏戦暱搴︽儵缃氾級锛岄暱鏌ヨ 鈫?澶?b
    pub fn auto_tune(&mut self) {
        let history = self.query_history.lock().unwrap();
        if history.len() < 10 {
            return;
        }

        // 鍒嗘瀽鏈€杩?10 鏉℃煡璇㈢殑骞冲潎闀垮害
        let recent: Vec<&String> = history.iter().rev().take(10).collect();
        let avg_query_len: f32 =
            recent.iter().map(|q| tokenize(q).len() as f32).sum::<f32>() / recent.len() as f32;
        drop(history); // 灏芥棭閲婃斁閿?
        // 鑷€傚簲 b锛氱煭鏌ヨ b 灏忥紝闀挎煡璇?b 澶?        // 鐭煡璇?(<3 璇? b=0.4锛岄暱鏌ヨ (>6 璇? b=0.9
        let target_b = 0.4 + (avg_query_len / 10.0).min(0.5);
        self.params.b = 0.7 * self.params.b + 0.3 * target_b; // 骞虫粦鏇存柊

        // 鑷€傚簲 k1锛氭煡璇㈣秺澶氳秺澶氭牱锛宬1 鍙互绋嶅ぇ锛堟洿鍏呭垎鍒╃敤璇嶉锛?        if self.query_history.lock().unwrap().len() > 100 {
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
                // BM25+: IDF 脳 [ (tf 脳 (k1+1)) / (tf + k1 脳 norm) + delta ]
                // delta 浣滀负鍔犳€?boost 鍔犲湪 TF 楗卞拰鍑芥暟澶栭儴锛圠v & Zhai, CIKM 2011锛?                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                idf * ((tf * (k1 + 1.0)) / (tf + k1 * norm) + self.params.delta)
            }
        }
    }

}

impl Default for TextPostingIndex {
    fn default() -> Self {
        Self::new()
    }
}
