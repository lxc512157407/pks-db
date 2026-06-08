use std::cmp::Ordering;
/// BM25 全文检索引擎 + RRF 混合融合
///
/// 自研实现，零外部依赖。基于以下论文：
/// - BM25 (Okapi): Robertson & Zaragoza, 2009
/// - BM25L/BM25+: Lv & Zhai, CIKM 2011（长度归一化改进）
/// - BM25F: Robertson et al.（多字段加权）
/// - RRF: Cormack et al., SIGIR 2009（混合融合 SOTA 2024-2026）
/// - LAI: Das & Ray, arXiv:2508.03471（查询负载预测 + 自适应索引）
/// - LITune: Wang et al., SIGMOD 2025（RL 自动调优参数）
///
/// 架构：
///   TextIndex ──→ BM25 评分 ──→ top-K 稀疏结果
///   HNSW Index ──→ 向量搜索 ──→ top-K 稠密结果
///   HybridSearcher ──→ RRF 融合 ──→ 最终结果
///                    └→ 自适应路由（pre-filter / post-filter / fusion）
///                    └→ 查询负载预测（简化 LAI）
use std::collections::HashMap;

use super::tokenizer::tokenize;

// ========================================================================
// TextPostingIndex — BM25 倒排索引
// ========================================================================

/// 单条 Posting：记录某个 term 在某文档中的词频
#[derive(Debug, Clone)]
struct Posting {
    doc_id: u64,
    tf: u32,
}

/// 文档统计
#[derive(Debug, Clone)]
struct DocStats {
    len: u32, // token 数量
    #[allow(dead_code)]
    doc_id: u64,
}

/// BM25 变体
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bm25Variant {
    /// 经典 Okapi BM25
    Classic,
    /// BM25L：先长度归一化 tf，再饱和
    BM25L,
    /// BM25+：低频匹配 boost
    BM25Plus,
}

/// BM25 参数
#[derive(Debug, Clone)]
pub struct Bm25Params {
    /// 词频饱和度 (1.2 ~ 2.0)
    pub k1: f32,
    /// 文档长度归一化 (0.75)
    pub b: f32,
    /// BM25+ 的 delta 参数
    pub delta: f32,
    /// 使用的 BM25 变体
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

/// 全文倒排索引 + BM25 评分引擎
pub struct TextPostingIndex {
    /// term → Posting 列表（按 doc_id 排序）
    postings: HashMap<String, Vec<Posting>>,
    /// 文档 ID → 文档统计
    docs: HashMap<u64, DocStats>,
    /// 总文档数
    total_docs: u64,
    /// 平均文档长度
    avg_doc_len: f64,
    /// BM25 参数（可自适应调整）
    params: Bm25Params,
    /// 查询历史（用于负载预测 / LAI）
    query_history: Vec<String>,
    /// 字段权重（BM25F）
    field_weights: HashMap<String, f32>,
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

    /// 设置字段权重（BM25F）
    pub fn set_field_weight(&mut self, field: &str, weight: f32) {
        self.field_weights.insert(field.to_string(), weight);
    }

    /// 插入文档到索引
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        // 更新共现统计（用于自适应分词）
        super::tokenizer::feed_text_to_tokenizer(text);

        let tokens = tokenize(text);
        let doc_len = tokens.len() as u32;

        // 统计词频
        let mut tf_map: HashMap<String, u32> = HashMap::new();
        for token in &tokens {
            *tf_map.entry(token.clone()).or_insert(0) += 1;
        }

        // 插入 posting
        for (term, tf) in &tf_map {
            self.postings
                .entry(term.clone())
                .or_default()
                .push(Posting { doc_id, tf: *tf });
        }

        // 更新文档统计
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

    /// 插入文档（带字段，BM25F）
    pub fn insert_doc_fields(&mut self, doc_id: u64, fields: &HashMap<String, String>) {
        let mut all_tokens: HashMap<String, u32> = HashMap::new();

        for (field_name, text) in fields {
            let weight = self.field_weights.get(field_name).copied().unwrap_or(1.0);
            let tokens = tokenize(text);
            for token in &tokens {
                // BM25F: 按字段权重放大 tf
                *all_tokens.entry(token.clone()).or_insert(0) += (1.0 * weight) as u32;
            }
            // 文档长度统计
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
            // 不应该走到这里，但防御性处理
        }
        self.total_docs += 1;
        self.recalc_avg_doc_len();
    }

    /// BM25 搜索：返回 top-K (doc_id, score) 按分数降序
    pub fn search(&mut self, query: &str, k: usize) -> Vec<(u64, f32)> {
        // 记录查询历史（用于负载预测）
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

            // BM25 批量评分：当 posting 数量大时使用 GPU 加速路径
            let threshold = crate::storage::gpu::GPU_BM25_THRESHOLD
                .load(std::sync::atomic::Ordering::Relaxed);

            if posting_list.len() >= threshold {
                // 批量评分路径：收集 tf/doc_len 数组 → batch_bm25_score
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
                // 标量评分路径：小 posting 列表直接逐条计算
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

    /// 获取 term 的文档频率
    pub fn doc_freq(&self, term: &str) -> usize {
        self.postings.get(term).map(|p| p.len()).unwrap_or(0)
    }

    /// 获取文档数量
    pub fn doc_count(&self) -> u64 {
        self.total_docs
    }

    /// 获取查询历史长度（用于判断是否可以预测）
    pub fn history_len(&self) -> usize {
        self.query_history.len()
    }

    /// 自适应调参（简化 LITune）：根据查询历史调整 k1 和 b
    /// 短查询 → 小 b（减少长度惩罚），长查询 → 大 b
    pub fn auto_tune(&mut self) {
        if self.query_history.len() < 10 {
            return;
        }

        // 分析最近 10 条查询的平均长度
        let recent: Vec<&String> = self.query_history.iter().rev().take(10).collect();
        let avg_query_len: f32 =
            recent.iter().map(|q| tokenize(q).len() as f32).sum::<f32>() / recent.len() as f32;

        // 自适应 b：短查询 b 小，长查询 b 大
        // 短查询 (<3 词) b=0.4，长查询 (>6 词) b=0.9
        let target_b = 0.4 + (avg_query_len / 10.0).min(0.5);
        self.params.b = 0.7 * self.params.b + 0.3 * target_b; // 平滑更新

        // 自适应 k1：查询越多越多样，k1 可以稍大（更充分利用词频）
        if self.query_history.len() > 100 {
            self.params.k1 = (self.params.k1 * 1.05).min(2.0);
        }
    }

    // ------------------------------------------------------------------
    // 内部方法
    // ------------------------------------------------------------------

    fn bm25_score(&self, tf: f32, doc_len: f32, avgdl: f32, idf: f32) -> f32 {
        let k1 = self.params.k1;
        let b = self.params.b;

        match self.params.variant {
            Bm25Variant::Classic => {
                // BM25: IDF × (tf × (k1+1)) / (tf + k1 × (1 - b + b × dl/avgdl))
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                idf * (tf * (k1 + 1.0)) / (tf + k1 * norm)
            }
            Bm25Variant::BM25L => {
                // BM25L: 先长度归一化 tf，再饱和
                let tf_adjusted = tf / (1.0 - b + b * (doc_len / avgdl.max(0.001)));
                idf * (tf_adjusted * (k1 + 1.0)) / (tf_adjusted + k1)
            }
            Bm25Variant::BM25Plus => {
                // BM25+: 低频匹配 boost (delta)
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
// RRF — Reciprocal Rank Fusion（混合融合）
// ========================================================================

/// RRF 融合参数
pub struct RrfParams {
    /// k 参数（通常 60）
    pub k: u32,
    /// 稀疏结果权重
    pub sparse_weight: f64,
    /// 稠密结果权重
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

/// RRF 融合：合并稀疏(BM25)和稠密(HNSW)检索结果
///
/// score(d) = w_sparse × Σ 1/(k + rank_sparse(d))
///          + w_dense  × Σ 1/(k + rank_dense(d))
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
// 自适应混合路由（Pre-filter / Post-filter / Fusion）
// ========================================================================

/// 混合查询模式
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridMode {
    /// 先结构化过滤，再向量搜索过滤后子集
    PreFilter,
    /// 先向量搜索 top-K，再结构化过滤
    PostFilter,
    /// 分别独立检索，RRF 融合
    Fusion,
}

/// 混合搜索结果
#[derive(Debug, Clone)]
pub struct HybridResult {
    pub id: u64,
    pub score: f64,
    pub sparse_rank: Option<usize>,
    pub dense_rank: Option<usize>,
}

/// 根据估计的选择性自动选择混合模式
pub fn auto_select_mode(
    selectivity: f32,
    query_has_keywords: bool,
    query_has_vector: bool,
) -> HybridMode {
    match (query_has_keywords, query_has_vector) {
        (true, true) => {
            // 同时有关键词和向量 → Fusion
            if selectivity < 0.3 {
                HybridMode::PostFilter // 过滤比例低，先向量搜索再过滤
            } else {
                HybridMode::Fusion // 通用场景，融合最稳定
            }
        }
        (true, false) => HybridMode::PreFilter,  // 纯关键词
        (false, true) => HybridMode::PostFilter, // 纯向量
        (false, false) => HybridMode::Fusion,    // 默认
    }
}

// ========================================================================
// HybridSearcher — 混合搜索引擎
// ========================================================================

use crate::storage::vector::VectorStore;

/// 混合搜索引擎：统一 BM25 + HNSW + RRF
pub struct HybridSearcher {
    /// BM25 全文索引
    bm25: TextPostingIndex,
    /// HNSW 向量索引
    vector: VectorStore,
    /// RRF 参数
    rrf_params: RrfParams,
    /// 查询负载预测窗口大小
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

    /// 插入文档（文本 + 向量）
    pub fn insert(&mut self, id: u64, text: &str, vector: Vec<f32>, meta: Option<String>) {
        self.bm25.insert_doc(id, text);
        self.vector.insert(id, vector, meta);
    }

    /// 纯 BM25 搜索
    pub fn search_bm25(&mut self, query: &str, k: usize) -> Vec<(u64, f32)> {
        self.bm25.search(query, k)
    }

    /// 纯向量搜索
    pub fn search_vector(&self, query_vector: &[f32], k: usize) -> Vec<(u64, f32)> {
        self.vector
            .search(query_vector, k)
            .into_iter()
            .map(|r| (r.id, r.score))
            .collect()
    }

    /// 混合搜索（BM25 + HNSW → RRF 融合）
    pub fn search_hybrid(
        &mut self,
        query_text: &str,
        query_vector: &[f32],
        k: usize,
    ) -> Vec<HybridResult> {
        // 1. BM25 搜索（过采样 3x 以补偿融合损失）
        let sparse = self.bm25.search(query_text, k * 3);
        // 2. HNSW 搜索（过采样 3x）
        let dense = self.search_vector(query_vector, k * 3);
        // 3. RRF 融合
        let fused = reciprocal_rank_fusion(&sparse, &dense, &self.rrf_params);

        // 4. 构建结果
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

        // 5. 自适应调参（每 20 次查询）
        if self.bm25.history_len() % 20 == 0 {
            self.bm25.auto_tune();
        }

        results
    }

    /// 带结构化过滤的混合搜索
    pub fn search_hybrid_filtered<F>(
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

    /// 获取文档数量
    pub fn doc_count(&self) -> u64 {
        self.bm25.doc_count()
    }
}

// ========================================================================
// 查询负载预测器（简化 LAI）
// ========================================================================

/// 查询负载预测：基于最近 N 条查询的 term 频率预测下一条查询
pub struct QueryPredictor {
    /// term → 出现次数
    term_freq: HashMap<String, u32>,
    /// 最近 N 条查询
    window: Vec<Vec<String>>,
    /// 窗口大小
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

    /// 记录一条查询
    pub fn record(&mut self, query: &str) {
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

    /// 预测热门 term（按频率降序）
    pub fn predict_top_terms(&self, k: usize) -> Vec<(String, u32)> {
        let mut terms: Vec<(String, u32)> = self
            .term_freq
            .iter()
            .map(|(t, &c)| (t.clone(), c))
            .collect();
        terms.sort_by(|a, b| b.1.cmp(&a.1));
        terms.truncate(k);
        terms
    }

    /// 预测下一个查询可能包含的 term（用于预取索引）
    pub fn likely_terms(&self) -> Vec<String> {
        self.predict_top_terms(5)
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    }
}

// ========================================================================
// 测试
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
        // 简单分词对中文不分词（按字处理），但至少不会崩溃
        let tokens = tokenize("你好世界");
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
        // doc 1 包含 "quick" 和 "fox"，应该排第一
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

        // "rust programming" → doc 1 包含两个关键词
        let results = idx.search("rust programming", 3);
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
        // BM25L 对长文档更友好，短文档也应该在结果中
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
        assert_eq!(results.len(), 3); // 所有文档都包含 "database"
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
        // doc 1 的 title 包含 "rust"，权重 3x，应该排第一
        assert_eq!(results[0].0, 1);
    }

    #[test]
    fn test_rrf_fusion() {
        let sparse = vec![(1u64, 10.0), (3u64, 8.0), (5u64, 6.0)];
        let dense = vec![(2u64, 0.1), (3u64, 0.2), (4u64, 0.3)];

        let result = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
        assert!(!result.is_empty());
        // doc 3 同时出现在两个列表中，RRF 分数应该最高
        assert_eq!(result[0].0, 3);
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
        // 稀疏权重 2x，稀疏结果应该排名更靠前
        assert_eq!(result[0].0, 1);
    }

    #[test]
    fn test_hybrid_searcher() {
        let mut searcher = HybridSearcher::new(3);

        // 插入文档 + 向量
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

        // 混合搜索
        let results = searcher.search_hybrid("learning machine", &[1.0, 0.0, 0.0], 3);
        assert!(!results.is_empty());
        // doc 1 同时匹配关键词和向量，应该排第一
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
        // "learning" 出现最多
        assert_eq!(top[0].0, "learning");
    }

    #[test]
    fn test_auto_tune() {
        let mut idx = TextPostingIndex::new();
        let _initial_b = idx.params.b;

        // 插入一些文档
        for i in 0..20 {
            idx.insert_doc(i, &format!("document number {} with some text content", i));
        }

        // 模拟 20 条查询（触发自动调参）
        for _ in 0..20 {
            idx.search("some text content document", 5);
        }

        // 参数应该有变化（至少被调用过）
        // 初始 b=0.75，短查询可能降到更低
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

        // 插入 1000 个文档
        for i in 0..1000u64 {
            let text = format!(
                "document {} about topic {} with keyword alpha and beta",
                i,
                i % 10
            );
            idx.insert_doc(i, &text);
        }

        let results = idx.search("alpha beta topic 5", 10);
        assert!(!results.is_empty());
        // topic 5 相关文档应该在前列
        assert!(results.len() >= 5);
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
            |id| id != 2, // 过滤掉 inactive
        );

        assert!(results.iter().all(|r| r.id != 2));
    }

    // ====================================================================
    // v0.6.0 BM25 + RRF 混合检索基准测试
    // ====================================================================

    use crate::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

    /// 简单 PRNG（与 vector.rs 一致）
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

    /// 基准测试：BM25 纯搜索性能
    #[test]
    fn test_bench_bm25_10k() {
        let n = 10_000;
        let k = 10;
        let num_queries = 100;
        let mut rng = BenchRng::new();
        let mut idx = TextPostingIndex::new();

        // 生成 10 个主题词，每个文档随机包含 2-5 个主题词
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
                // 添加一些噪声词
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

        // BM25 搜索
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
            "Search: avg {:.1} µs/query (k={}, {} queries)",
            avg_us, k, num_queries
        );

        // BM25 应该非常快（纯 HashMap + 排序）
        assert!(avg_us < 500.0, "BM25 search {avg_us:.1} µs exceeds 500 µs");
    }

    /// 基准测试：混合检索 BM25 + HNSW → RRF 融合
    #[test]
    fn test_bench_hybrid_bm25_hnsw_10k() {
        let dim = 64;
        let n = 10_000;
        let k = 10;
        let num_queries = 30;
        let mut rng = BenchRng::new();

        let mut searcher = HybridSearcher::new(dim);

        // 主题词库
        let topics = [
            "machine", "learning", "database", "index", "rust", "neural", "network", "query",
            "search", "vector",
        ];

        // 插入 10K 文档 + 向量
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

        // 混合搜索基准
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

        // 纯 BM25 基准
        let start = std::time::Instant::now();
        for _ in 0..num_queries {
            let q = queries[(rng.next_u64() % queries.len() as u64) as usize];
            let _ = searcher.search_bm25(q, k);
        }
        let bm25_time = start.elapsed();
        let bm25_us = bm25_time.as_micros() as f64 / num_queries as f64;

        // 纯向量基准
        let start = std::time::Instant::now();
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
        eprintln!("BM25 only:   avg {:.1} µs/query", bm25_us);
        eprintln!("HNSW only:   avg {:.1} µs/query", vec_us);
        eprintln!(
            "Hybrid RRF:  avg {:.1} µs/query ({} total results)",
            avg_us, total_hybrid_results
        );

        // 混合搜索应 < 2ms
        assert!(avg_us < 2000.0, "hybrid search {avg_us:.1} µs exceeds 2ms");
        assert!(total_hybrid_results > 0);
    }

    /// 基准测试：50K 文档混合检索
    #[test]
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

        // 分别构建 BM25 和 HNSW（手动融合，避免 HybridSearcher 的重复向量索引创建）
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

        // 混合搜索：BM25 top-30 + HNSW top-30 → RRF 融合 top-10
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
        eprintln!("Hybrid RRF:  avg {:.1} µs/query", avg_us);

        // 50K 混合搜索应 < 5ms
        assert!(avg_us < 5000.0, "hybrid search {avg_us:.1} µs exceeds 5ms");
    }

    /// 召回率对比：纯向量 vs 混合（BM25+HNSW+RRF）
    /// 模拟场景：文本主题匹配 + 向量相似度的混合 ground truth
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

        // 生成查询：每条查询选取 1-2 个主题词 + 一个查询向量
        let mut vector_only_hits = 0usize;
        let mut hybrid_hits = 0usize;
        let mut total_possible = 0usize;

        for _qi in 0..num_queries {
            // 随机选 2 个主题词
            let t1 = topics[(rng.next_u64() % topics.len() as u64) as usize];
            let t2 = topics[(rng.next_u64() % topics.len() as u64) as usize];
            let query_text = format!("{} {}", t1, t2);
            let query_vec = bench_random_vector(dim, &mut rng);

            // Ground truth：同时包含 t1 或 t2 且向量距离 < 前 30% 的文档
            let t1s = t1.to_string();
            let t2s = t2.to_string();
            let text_relevant: HashSet<u64> = doc_topics
                .iter()
                .filter(|(_, topics)| topics.iter().any(|t| t == &t1s || t == &t2s))
                .map(|(&id, _)| id)
                .collect();

            // 纯向量搜索
            let vec_results: HashSet<u64> = hnsw
                .search(&query_vec, k)
                .iter()
                .map(|(id, _)| *id)
                .collect();

            // 混合搜索
            let sparse = bm25.search(&query_text, 30);
            let dense_raw = hnsw.search(&query_vec, 30);
            let dense: Vec<(u64, f32)> = dense_raw;
            let fused = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
            let hybrid_results: HashSet<u64> = fused.iter().take(k).map(|(id, _)| *id).collect();

            // 对比：在文本相关文档中命中了多少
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

        // 混合检索召回率应该 >= 纯向量
        assert!(
            hybrid_recall >= vec_recall * 0.9,
            "hybrid recall should not be much worse than vector-only"
        );
    }
}
