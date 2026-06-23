//! 实现成熟度: [Full]
//!
/// BM25 搜索和评分实现
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use super::super::super::tokenizer::tokenize;
use super::super::predictor::QueryPredictor;
use super::types::{Bm25Params, Bm25Variant, IndexData, Posting};

// A46: 全局查询负载预测器，记录每次 BM25 查询用于预测热门 term
// H60 修复：改用 RwLock 减少锁竞争，读操作（likely_terms）可并发
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static QUERY_PREDICTOR: once_cell::sync::Lazy<RwLock<QueryPredictor>> =
    once_cell::sync::Lazy::new(|| RwLock::new(QueryPredictor::new(64)));

/// 全文倒排索引 + BM25 评分引擎
pub struct TextPostingIndex {
    pub(crate) data: IndexData,
    /// 公开访问 BM25 参数（用于测试和外部调参）
    pub params: Bm25Params,
}

impl TextPostingIndex {
    /// 创建新的空索引
    pub fn new() -> Self {
        let params = Bm25Params::default();
        Self {
            params: params.clone(),
            data: IndexData {
                postings: HashMap::new(),
                docs: HashMap::new(),
                total_docs: 0,
                total_doc_len: 0,
                avg_doc_len: 0.0,
                params,
                query_history: Mutex::new(Vec::new()),
                field_weights: HashMap::new(),
            },
        }
    }

    /// 使用指定参数创建索引
    pub fn with_params(params: Bm25Params) -> Self {
        Self {
            params: params.clone(),
            data: IndexData {
                params,
                ..Self::new().data
            },
        }
    }

    /// 同步 params 到内部数据
    fn sync_params(&mut self) {
        self.data.params = self.params.clone();
    }

    /// BM25 搜索：返回 top-K (doc_id, score) 按分数降序
    /// B31/B32: 改为 &self 让多个并发搜索可共享 read 锁。
    pub fn search(&self, query: &str, k: usize) -> Vec<(u64, f32)> {
        const MAX_QUERY_HISTORY: usize = 1000;
        {
            if let Ok(mut history) = self.data.query_history.lock() {
                if history.len() >= MAX_QUERY_HISTORY {
                    let drain_count = history.len() - MAX_QUERY_HISTORY + 1;
                    history.drain(0..drain_count);
                }
                history.push(query.to_string());
            }
        }

        // A46: 记录查询 term 到预测器，用于预测热门 term（预取索引）
        if let Ok(mut predictor) = QUERY_PREDICTOR.write() {
            predictor.record(query);
        }

        let tokens = tokenize(query);
        if tokens.is_empty() {
            return vec![];
        }

        let mut seen = std::collections::HashSet::new();
        let mut tokens: Vec<String> = tokens
            .into_iter()
            .filter(|t| seen.insert(t.clone()))
            .collect();

        // A46: query expansion using predicted likely terms
        let likely_terms = self.predicted_likely_terms();
        for term in likely_terms {
            if !tokens.contains(&term) && self.data.postings.contains_key(&term) {
                tokens.push(term);
            }
        }

        let mut scores: HashMap<u64, f32> = HashMap::new();

        for term in &tokens {
            let posting_list = match self.data.postings.get(term) {
                Some(p) => p,
                None => continue,
            };
            let df = posting_list.len() as f64;
            let n = self.data.total_docs as f64;
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln() as f32;

            let threshold =
                crate::storage::gpu::GPU_BM25_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed);

            if posting_list.len() >= threshold && self.params.variant == Bm25Variant::Classic {
                let mut tf_vec = Vec::with_capacity(posting_list.len());
                let mut dl_vec = Vec::with_capacity(posting_list.len());
                let mut valid_postings: Vec<&Posting> = Vec::with_capacity(posting_list.len());
                for posting in posting_list {
                    let doc_len = match self.data.docs.get(&posting.doc_id) {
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
                    avgdl: self.data.avg_doc_len as f32,
                    idf,
                };
                let batch_scores =
                    crate::storage::gpu::batch_bm25_score(&batch_input, &batch_params);
                for (i, posting) in valid_postings.iter().enumerate() {
                    *scores.entry(posting.doc_id).or_insert(0.0) += batch_scores[i];
                }
            } else {
                for posting in posting_list {
                    let doc_len = match self.data.docs.get(&posting.doc_id) {
                        Some(d) => d.len as f32,
                        None => continue,
                    };
                    let tf = posting.tf as f32;
                    let avgdl = self.data.avg_doc_len as f32;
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

    fn bm25_score(&self, tf: f32, doc_len: f32, avgdl: f32, idf: f32) -> f32 {
        let k1 = self.params.k1;
        let b = self.params.b;
        match self.params.variant {
            Bm25Variant::Classic => {
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                idf * (tf * (k1 + 1.0)) / (tf + k1 * norm)
            }
            Bm25Variant::BM25L => {
                let tf_adjusted = tf / (1.0 - b + b * (doc_len / avgdl.max(0.001)));
                idf * (tf_adjusted * (k1 + 1.0)) / (tf_adjusted + k1)
            }
            Bm25Variant::BM25Plus => {
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                idf * ((tf * (k1 + 1.0)) / (tf + k1 * norm) + self.params.delta)
            }
        }
    }

    /// 获取 term 的文档频率
    pub fn doc_freq(&self, term: &str) -> usize {
        self.data.postings.get(term).map(|p| p.len()).unwrap_or(0)
    }

    /// 获取文档数量
    pub fn doc_count(&self) -> u64 {
        self.data.total_docs
    }

    /// 获取查询历史长度
    pub fn history_len(&self) -> usize {
        self.data
            .query_history
            .lock()
            .map(|history| history.len())
            .unwrap_or(0)
    }

    /// 自适应调参
    pub fn auto_tune(&mut self) {
        self.sync_params();
        let history = match self.data.query_history.lock() {
            Ok(history) => history,
            Err(_) => return,
        };
        if history.len() < 10 {
            return;
        }
        let recent: Vec<&String> = history.iter().rev().take(10).collect();
        let avg_query_len: f32 =
            recent.iter().map(|q| tokenize(q).len() as f32).sum::<f32>() / recent.len() as f32;
        drop(history);
        let target_b = 0.4 + (avg_query_len / 10.0).min(0.5);
        self.data.params.b = 0.7 * self.data.params.b + 0.3 * target_b;
        // H61: k1 双向调整 — 根据平均查询长度决定增减方向
        // 长查询（多 term） → 增大 k1（term 饱和更重要）
        // 短查询（少 term） → 减小 k1（避免过度饱和惩罚）
        if self
            .data
            .query_history
            .lock()
            .map(|history| history.len() > 100)
            .unwrap_or(false)
        {
            if avg_query_len > 5.0 {
                self.data.params.k1 = (self.data.params.k1 * 1.05).min(2.0);
            } else {
                self.data.params.k1 = (self.data.params.k1 * 0.95).max(0.5);
            }
        }
        self.params = self.data.params.clone();
    }

    /// 设置字段权重（BM25F）
    pub fn set_field_weight(&mut self, field: &str, weight: f32) {
        self.data.field_weights.insert(field.to_string(), weight);
    }

    /// A46: 获取查询负载预测器预测的热门 term（可用于预取索引）
    pub fn predicted_likely_terms(&self) -> Vec<String> {
        match QUERY_PREDICTOR.read() {
            Ok(p) => p.likely_terms(),
            Err(_) => Vec::new(),
        }
    }
}

impl Default for TextPostingIndex {
    fn default() -> Self {
        Self::new()
    }
}
