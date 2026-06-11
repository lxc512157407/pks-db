/// BM25 倒排索引核心实现
///
/// 包含：
/// - TextPostingIndex: 全文倒排索引 + BM25 评分引擎
/// - Bm25Params/Bm25Variant: BM25 参数和变体
/// - Posting/DocStats: 内部数据结构
///
/// 支持三种 BM25 变体：
/// - Classic: 经典 Okapi BM25
/// - BM25L: 先长度归一化 tf，再饱和
/// - BM25+: 低频匹配 boost
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Mutex;

use super::super::tokenizer::tokenize;

// ========================================================================
// 内部数据结构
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
    /// token 数量
    len: u32,
    #[allow(dead_code)]
    doc_id: u64,
}

// ========================================================================
// BM25 参数配置
// ========================================================================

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

// ========================================================================
// TextPostingIndex — BM25 倒排索引
// ========================================================================

/// 全文倒排索引 + BM25 评分引擎
pub struct TextPostingIndex {
    /// term → Posting 列表（按 doc_id 排序）
    postings: HashMap<String, Vec<Posting>>,
    /// 文档 ID → 文档统计
    docs: HashMap<u64, DocStats>,
    /// 总文档数
    total_docs: u64,
    /// 所有文档 token 总长度（用于增量更新 avg_doc_len）
    total_doc_len: u64,
    /// 平均文档长度
    avg_doc_len: f64,
    /// BM25 参数（可自适应调整）
    pub(crate) params: Bm25Params,
    /// 查询历史（用于负载预测 / LAI），用 Mutex 实现内部可变性
    query_history: Mutex<Vec<String>>,
    /// 字段权重（BM25F）
    field_weights: HashMap<String, f32>,
}

impl TextPostingIndex {
    /// 创建新的空索引
    pub fn new() -> Self {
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

    /// 使用指定参数创建索引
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
        // 检测重复 doc_id，防止索引数据被静默污染
        if self.docs.contains_key(&doc_id) {
            return;
        }

        // 更新共现统计（用于自适应分词）
        super::super::tokenizer::feed_text_to_tokenizer(text);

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
        self.total_doc_len += doc_len as u64;
        self.avg_doc_len = if self.total_docs > 0 { self.total_doc_len as f64 / self.total_docs as f64 } else { 0.0 };
    }

    /// 从索引中移除文档
    ///
    /// 遍历所有 posting 列表，删除属于该文档的条目
    pub fn remove_doc(&mut self, doc_id: u64) {
        if self.docs.remove(&doc_id).is_none() {
            return;
        }
        // 从 posting 列表中移除该文档的条目
        for postings in self.postings.values_mut() {
            postings.retain(|p| p.doc_id != doc_id);
        }
        // 清理空的 term
        self.postings.retain(|_, v| !v.is_empty());
        self.total_docs = self.total_docs.saturating_sub(1);
        self.avg_doc_len = if self.total_docs > 0 { self.total_doc_len as f64 / self.total_docs as f64 } else { 0.0 };
    }

    /// 插入文档（带字段，BM25F）
    pub fn insert_doc_fields(&mut self, doc_id: u64, fields: &HashMap<String, String>) {
        // 检测重复 doc_id，防止 posting 列表被静默污染
        if self.docs.contains_key(&doc_id) {
            return;
        }

        let mut all_tokens: HashMap<String, f32> = HashMap::new();

        for (field_name, text) in fields {
            let weight = self.field_weights.get(field_name).copied().unwrap_or(1.0);
            let tokens = tokenize(text);
            for token in &tokens {
                // BM25F: 按字段权重缩放 tf（浮点累加避免截断）
                *all_tokens.entry(token.clone()).or_insert(0.0) += weight;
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
                .push(Posting { doc_id, tf: tf.round().max(1.0) as u32 });
        }

        // 仅在新文档时更新计数（docs.entry().or_insert 已在上方处理）
        if self.docs.get(&doc_id).map_or(true, |d| d.len == 0) {
            // 首次插入时 docs 已在上方 or_insert 中创建，total_docs 只增一次
        }
        // 使用 docs.len() 确保 total_docs 与实际文档数一致
        self.total_docs = self.docs.len() as u64;
        // 增量更新 total_doc_len 和 avg_doc_len
        self.total_doc_len = self.docs.values().map(|d| d.len as u64).sum();
        self.avg_doc_len = if self.total_docs > 0 { self.total_doc_len as f64 / self.total_docs as f64 } else { 0.0 };
    }

    /// BM25 搜索：返回 top-K (doc_id, score) 按分数降序
    pub fn search(&self, query: &str, k: usize) -> Vec<(u64, f32)> {
        // 记录查询历史（用于负载预测），保留最近 1000 条
        const MAX_QUERY_HISTORY: usize = 1000;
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

        // 去重：BM25 中每个 query term 只应计一次
        let mut seen = std::collections::HashSet::new();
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

            // BM25 批量评分：当 posting 数量大时使用 GPU 加速路径
            // 注意：GPU 路径当前仅支持 Classic BM25，非 Classic 变体走标量路径保证评分一致性
            let threshold = crate::storage::gpu::GPU_BM25_THRESHOLD
                .load(std::sync::atomic::Ordering::Relaxed);

            if posting_list.len() >= threshold && self.params.variant == Bm25Variant::Classic {
                // 批量评分路径：收集 tf/doc_len 数组 → batch_bm25_score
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
                // 标量评分路径：小 posting 列表直接逐条计算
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
        self.query_history.lock().unwrap().len()
    }

    /// 自适应调参（简化 LITune）：根据查询历史调整 k1 和 b
    /// 短查询 → 小 b（减少长度惩罚），长查询 → 大 b
    pub fn auto_tune(&mut self) {
        let history = self.query_history.lock().unwrap();
        if history.len() < 10 {
            return;
        }

        // 分析最近 10 条查询的平均长度
        let recent: Vec<&String> = history.iter().rev().take(10).collect();
        let avg_query_len: f32 =
            recent.iter().map(|q| tokenize(q).len() as f32).sum::<f32>() / recent.len() as f32;
        drop(history); // 尽早释放锁

        // 自适应 b：短查询 b 小，长查询 b 大
        // 短查询 (<3 词) b=0.4，长查询 (>6 词) b=0.9
        let target_b = 0.4 + (avg_query_len / 10.0).min(0.5);
        self.params.b = 0.7 * self.params.b + 0.3 * target_b; // 平滑更新

        // 自适应 k1：查询越多越多样，k1 可以稍大（更充分利用词频）
        if self.query_history.lock().unwrap().len() > 100 {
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
                // BM25+: IDF × [ (tf × (k1+1)) / (tf + k1 × norm) + delta ]
                // delta 作为加性 boost 加在 TF 饱和函数外部（Lv & Zhai, CIKM 2011）
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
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
