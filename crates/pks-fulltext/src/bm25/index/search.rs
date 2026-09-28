//! 实现成熟度: [Full]
//!
/// BM25 搜索和评分实现
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use super::super::super::tokenizer::tokenize;
use super::super::predictor::QueryPredictor;
use super::types::{Bm25Params, Bm25Variant, IndexData, Posting};

/// 全文倒排索引 + BM25 评分引擎
///
/// 【架构设计】查询预测器为实例字段（非全局 static），借鉴 env_override 的 MockEnv
/// 依赖注入哲学：每个索引实例持有独立的 `predictor`，测试天然并行安全，无需
/// serial_test / TEST_LOCK 序列化；生产环境各索引实例独立，消除全局锁争用。
pub struct TextPostingIndex {
    pub(crate) data: IndexData,
    /// 公开访问 BM25 参数（用于测试和外部调参）
    pub params: Bm25Params,
    /// A46: 查询负载预测器（实例级，记录每次查询用于预测热门 term 做查询扩展）
    /// RwLock 允许 N 线程并发读（likely_terms），仅记录查询时短暂持写锁。
    predictor: RwLock<QueryPredictor>,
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
            predictor: RwLock::new(QueryPredictor::new(64)),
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
            predictor: RwLock::new(QueryPredictor::new(64)),
        }
    }

    /// 同步 params 到内部数据
    fn sync_params(&mut self) {
        self.data.params = self.params.clone();
    }

    /// BM25 搜索：返回 top-K (doc_id, score) 按分数降序
    /// B31/B32: 改为 &self 让多个并发搜索可共享 read 锁。
    pub fn search(&self, query: &str, k: usize) -> Vec<(u64, f32)> {
        self.record_query_history(query);

        let tokens = self.tokenize_and_expand(query);
        if tokens.is_empty() {
            return vec![];
        }

        let scores = self.collect_term_scores(&tokens);

        let mut result: Vec<(u64, f32)> = scores.into_iter().collect();
        result.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 记录查询历史（环形截断）并同步到全局查询预测器。
    fn record_query_history(&self, query: &str) {
        const MAX_QUERY_HISTORY: usize = 1000;
        if let Ok(mut history) = self.data.query_history.lock() {
            if history.len() >= MAX_QUERY_HISTORY {
                let drain_count = history.len() - MAX_QUERY_HISTORY + 1;
                history.drain(0..drain_count);
            }
            history.push(query.to_string());
        }

        // A46: 记录查询 term 到实例预测器，用于预测热门 term（预取索引）
        if let Ok(mut predictor) = self.predictor.write() {
            predictor.record(query);
        }
    }

    /// 分词、去重，并用预测的热门 term 做查询扩展，返回最终 term 列表。
    fn tokenize_and_expand(&self, query: &str) -> Vec<String> {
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
        tokens
    }

    /// 遍历所有 term 的 posting list，计算 BM25 分数并汇总到 scores map。
    fn collect_term_scores(&self, tokens: &[String]) -> HashMap<u64, f32> {
        let mut scores: HashMap<u64, f32> = HashMap::new();
        for term in tokens {
            let Some(posting_list) = self.data.postings.get(term) else {
                continue;
            };
            let df = posting_list.len() as f64;
            let n = self.data.total_docs as f64;
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln() as f32;
            self.score_term(posting_list, idf, &mut scores);
        }
        scores
    }

    /// 对单个 term 的 posting list 评分：posting 量超阈值且 Classic 变体走 GPU 批量路径，否则走 CPU 标量路径。
    fn score_term(&self, posting_list: &[Posting], idf: f32, scores: &mut HashMap<u64, f32>) {
        #[cfg(feature = "gpu")]
        {
            let threshold =
                pks_gpu::gpu::GPU_BM25_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed);

            if posting_list.len() >= threshold && self.params.variant == Bm25Variant::Classic {
                self.score_term_via_gpu(posting_list, idf, scores);
                return;
            }
        }
        self.score_term_via_cpu(posting_list, idf, scores);
    }

    /// GPU 批量评分路径：收集 tf/doc_len 向量后调用批量 BM25 内核。
    #[cfg(feature = "gpu")]
    fn score_term_via_gpu(
        &self,
        posting_list: &[Posting],
        idf: f32,
        scores: &mut HashMap<u64, f32>,
    ) {
        let mut tf_vec = Vec::with_capacity(posting_list.len());
        let mut dl_vec = Vec::with_capacity(posting_list.len());
        let mut valid_postings: Vec<&Posting> = Vec::with_capacity(posting_list.len());
        for posting in posting_list {
            let Some(d) = self.data.docs.get(&posting.doc_id) else {
                continue;
            };
            tf_vec.push(posting.tf as f32);
            dl_vec.push(d.len as f32);
            valid_postings.push(posting);
        }
        let batch_input = pks_gpu::gpu::Bm25BatchInput {
            tf: tf_vec,
            doc_len: dl_vec,
        };
        let batch_params = pks_gpu::gpu::Bm25BatchParams {
            k1: super::types::effective_k1(self.params.k1),
            b: super::types::effective_b(self.params.b),
            avgdl: self.data.avg_doc_len as f32,
            idf,
        };
        let batch_scores = pks_gpu::gpu::batch_bm25_score(&batch_input, &batch_params);
        for (i, posting) in valid_postings.iter().enumerate() {
            *scores.entry(posting.doc_id).or_insert(0.0) += batch_scores[i];
        }
    }

    /// CPU 标量评分路径：逐条计算 BM25 分数。
    fn score_term_via_cpu(
        &self,
        posting_list: &[Posting],
        idf: f32,
        scores: &mut HashMap<u64, f32>,
    ) {
        let avgdl = self.data.avg_doc_len as f32;
        for posting in posting_list {
            let Some(d) = self.data.docs.get(&posting.doc_id) else {
                continue;
            };
            let tf = posting.tf as f32;
            let doc_len = d.len as f32;
            let score = self.bm25_score(tf, doc_len, avgdl, idf);
            *scores.entry(posting.doc_id).or_insert(0.0) += score;
        }
    }

    fn bm25_score(&self, tf: f32, doc_len: f32, avgdl: f32, idf: f32) -> f32 {
        let k1 = super::types::effective_k1(self.params.k1);
        let b = super::types::effective_b(self.params.b);
        match self.params.variant {
            Bm25Variant::Classic => {
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                let denominator = tf + k1 * norm;
                idf * (tf * (k1 + 1.0)) / denominator.max(0.001)
            }
            Bm25Variant::BM25L => {
                let tf_adjusted = tf / (1.0 - b + b * (doc_len / avgdl.max(0.001)));
                let denominator = tf_adjusted + k1;
                idf * (tf_adjusted * (k1 + 1.0)) / denominator.max(0.001)
            }
            Bm25Variant::BM25Plus => {
                let norm = 1.0 - b + b * (doc_len / avgdl.max(0.001));
                let denominator = tf + k1 * norm;
                idf * ((tf * (k1 + 1.0)) / denominator.max(0.001) + self.params.delta)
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
        match self.predictor.read() {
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

#[cfg(test)]
mod search_tests {
    use super::*;
    use crate::bm25::index::types::{Bm25Variant, set_runtime_b, set_runtime_k1, effective_b, effective_k1};

    /// RAII：还原运行时 k1/b 覆盖（全局静态防串扰）
    struct ParamsGuard;
    impl ParamsGuard {
        fn new() -> Self {
            set_runtime_k1(0.0);
            set_runtime_b(-1.0);
            ParamsGuard
        }
    }
    impl Drop for ParamsGuard {
        fn drop(&mut self) {
            set_runtime_k1(0.0);
            set_runtime_b(-1.0);
        }
    }

    fn sample_index() -> TextPostingIndex {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "the quick brown fox");
        idx.insert_doc(2, "the lazy dog sleeps");
        idx.insert_doc(3, "quick fox runs fast");
        idx
    }

    #[test]
    fn new_index_empty_search() {
        let idx = TextPostingIndex::new();
        assert_eq!(idx.doc_count(), 0);
        assert!(idx.search("anything", 10).is_empty());
    }

    #[test]
    fn insert_and_search_finds_matching_docs() {
        let idx = sample_index();
        assert_eq!(idx.doc_count(), 3);
        let hits = idx.search("quick", 10);
        assert_eq!(hits.len(), 2, "quick 在 doc1/doc3");
        assert!(hits[0].1 >= hits[1].1, "按分数降序");
    }

    #[test]
    fn search_unknown_term_empty() {
        let idx = sample_index();
        assert!(idx.search("zzz-not-exist", 10).is_empty());
    }

    #[test]
    fn remove_doc_updates_stats_and_search() {
        let mut idx = sample_index();
        idx.remove_doc(1);
        assert_eq!(idx.doc_count(), 2);
        let hits = idx.search("quick", 10);
        assert_eq!(hits.len(), 1, "doc1 已删");
        assert_eq!(hits[0].0, 3);
        // 删不存在 doc 幂等
        idx.remove_doc(999);
        assert_eq!(idx.doc_count(), 2);
        // 删空索引不 panic
        let mut empty = TextPostingIndex::new();
        empty.remove_doc(1);
        assert_eq!(empty.doc_count(), 0);
    }

    #[test]
    fn variants_all_rank_relevant_docs() {
        // 三变体对"quick"都应把 doc1/doc3 排在前面（相关性语义不因变体翻转）
        for variant in [Bm25Variant::Classic, Bm25Variant::BM25L, Bm25Variant::BM25Plus] {
            let params = Bm25Params { variant, ..Default::default() };
            let mut idx = TextPostingIndex::with_params(params);
            idx.insert_doc(1, "the quick brown fox");
            idx.insert_doc(2, "the lazy dog sleeps");
            let hits = idx.search("quick", 10);
            assert_eq!(hits.len(), 1, "{variant:?}: quick 只在 doc1");
            assert_eq!(hits[0].0, 1, "{variant:?}");
        }
    }

    #[test]
    fn runtime_overrides_take_precedence() {
        let _g = ParamsGuard::new();
        // 未覆盖 → 回落构建期
        let cfg_k1 = 1.5;
        assert_eq!(effective_k1(cfg_k1), cfg_k1);
        // 覆盖 k1=2.0 → 生效 2.0
        set_runtime_k1(2.0);
        assert_eq!(effective_k1(cfg_k1), 2.0);
        // k1<=0 清除
        set_runtime_k1(0.0);
        assert_eq!(effective_k1(cfg_k1), cfg_k1);

        // b 同款
        assert_eq!(effective_b(0.75), 0.75);
        set_runtime_b(0.5);
        assert!((effective_b(0.75) - 0.5).abs() < 1e-6);
        set_runtime_b(2.0); // 越界 → 清除
        assert_eq!(effective_b(0.75), 0.75);
    }

    #[test]
    fn insert_duplicate_doc_is_noop() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "hello world");
        let before = idx.doc_count();
        idx.insert_doc(1, "different content"); // 重复 doc_id
        assert_eq!(idx.doc_count(), before, "重复插入跳过");
    }

    #[test]
    fn insert_doc_fields_bm25f_path_works() {
        let mut idx = TextPostingIndex::new();
        let mut fields = std::collections::HashMap::new();
        fields.insert("title".to_string(), "quick guide".to_string());
        fields.insert("body".to_string(), "slow details".to_string());
        idx.insert_doc_fields(10, &fields);
        assert_eq!(idx.doc_count(), 1);
        let hits = idx.search("quick", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 10);
    }

    #[test]
    fn search_empty_query_or_empty_index() {
        let idx = sample_index();
        assert!(idx.search("", 10).is_empty(), "空查询");
        let mut idx2 = TextPostingIndex::new();
        idx2.insert_doc(1, "words here");
        assert!(idx2.search("", 5).is_empty());
    }

    /// 变异杀手（2026-09-26，mutants 出账 65 幸存者的单点收口）：
    /// bm25_score 此前只被"分数非零/降序"类弱断言覆盖——公式里换常量、翻
    /// 正负号、换 variant 分支的变异全部存活。数值锚（k1=1.5 b=0.75
    /// delta=1.0 默认参数，tf=2 doc_len=12 avgdl=10 idf=1.5）手算：
    ///   norm = 1 - 0.75 + 0.75×1.2 = 1.15
    ///   classic/l = idf×tf×(k1+1)/(tf+k1×norm) = 7.5/3.725 = 2.013423
    ///   plus = classic + idf×delta = 3.513423
    /// 三 variant 各断到 1e-4——公式任何一处变异（含 .max(0.001) 分母域
    /// 钳制）都会打破。另断言两条单调性与 avgdl=0 钳制不 NaN。
    #[test]
    fn bm25_score_formula_numeric_anchor() {
        let _g = ParamsGuard::new();
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "seed"); // 结构合法即可，打分走私有方法直调

        idx.params = crate::bm25::index::types::Bm25Params {
            k1: 1.5, b: 0.75, delta: 1.0,
            variant: Bm25Variant::Classic,
        };
        assert!((idx.bm25_score(2.0, 12.0, 10.0, 1.5) - 2.013423).abs() < 1e-4,
                "classic 数值锚");

        idx.params.variant = Bm25Variant::BM25L;
        // BM25L：tf_adj=2/1.15，分母 tf_adj+k1 → 代数上与 classic 同值（两分支公式各自独立成立）
        assert!((idx.bm25_score(2.0, 12.0, 10.0, 1.5) - 2.013423).abs() < 1e-4,
                "BM25L 数值锚");

        idx.params.variant = Bm25Variant::BM25Plus;
        assert!((idx.bm25_score(2.0, 12.0, 10.0, 1.5) - 3.513423).abs() < 1e-4,
                "BM25Plus 数值锚");

        // 长文档惩罚（b 的存在性）：同 tf，doc_len 大 → 分低
        idx.params.variant = Bm25Variant::Classic;
        let s_short = idx.bm25_score(2.0, 4.0, 10.0, 1.5);
        let s_long = idx.bm25_score(2.0, 40.0, 10.0, 1.5);
        assert!(s_short > s_long, "b>0 长文档应被惩罚: {s_short} vs {s_long}");

        // tf 饱和（k1 的存在性）：tf→∞ 极限 = idf×(k1+1) = 3.75
        let s1 = idx.bm25_score(1.0, 12.0, 10.0, 1.5);
        let s100 = idx.bm25_score(100.0, 12.0, 10.0, 1.5);
        let s1000 = idx.bm25_score(1000.0, 12.0, 10.0, 1.5);
        assert!(s100 > s1, "tf 增分不减");
        assert!(s1000 >= s100, "饱和后不降");
        assert!(s1000 < 1.5 * (1.5 + 1.0), "tf→∞ 上界 idf×(k1+1)=3.75");
        assert!((s1000 - 3.743542).abs() < 1e-3, "s1000 数值锚");

        // avgdl 钳制：0 不产生 NaN/inf（denominator.max 的存在性）
        let s_clamp = idx.bm25_score(2.0, 12.0, 0.0, 1.5);
        assert!(s_clamp.is_finite(), "avgdl=0 钳制后必须有限值");
    }

    /// 变异杀手（2026-09-26，mutants 出账 auto_tune 26 幸存者——全场次大单点）：
    /// 自适应调参此前零断言。数值锚（手算）+ 触发门槛 + k1 双向臂：
    ///   短查询 10 条 × 1 term：target_b = 0.4 + min(0.1, 0.5) = 0.5
    ///     b' = 0.7×0.75 + 0.3×0.5 = 0.675；history≤100 → k1 不动
    ///   长查询 10 条 × 20 term：target_b = 0.9
    ///     b' = 0.7×0.75 + 0.3×0.9 = 0.795；history>100 且 avg>5 → k1×1.05
    ///   短查询 + history>100 → k1×0.95（avg=5.0 走下调臂，>5.0 严格）
    ///   <10 条不触发；b 钳位 [0,1] 内不越界。
    #[test]
    fn auto_tune_numeric_anchor_and_arms() {
        let _g = ParamsGuard::new();

        // ── 门槛面：<10 条历史不动参数 ──
        let mut idx = TextPostingIndex::new();
        for _ in 0..9 {
            idx.search("solo", 10);
        }
        idx.auto_tune();
        assert!((idx.params.b - 0.75).abs() < 1e-6, "9 条不应触发 b 调整");
        assert!((idx.params.k1 - 1.5).abs() < 1e-6, "9 条不应触发 k1 调整");

        // ── 短查询面：10 条 × 1 term，b=0.675、k1 不动 ──
        let mut idx = TextPostingIndex::new();
        for _ in 0..10 {
            idx.search("solo", 10);
        }
        idx.auto_tune();
        assert!((idx.params.b - 0.675).abs() < 1e-4, "b 短查询锚，got {}", idx.params.b);
        assert!((idx.params.k1 - 1.5).abs() < 1e-6, "history≤100 k1 不动");

        // ── 长查询 + history>100：b=0.795、k1×1.05=1.575 ──
        let long_q = "w0 w1 w2 w3 w4 w5 w6 w7 w8 w9 w10 w11 w12 w13 w14 w15 w16 w17 w18 w19";
        let mut idx = TextPostingIndex::new();
        for _ in 0..101 {
            idx.search(long_q, 10);
        }
        idx.auto_tune();
        assert!((idx.params.b - 0.795).abs() < 1e-4, "b 长查询锚，got {}", idx.params.b);
        assert!((idx.params.k1 - 1.575).abs() < 1e-4, "k1 上调臂，got {}", idx.params.k1);

        // ── 短查询 + history>100：k1×0.95=1.425（avg=1.0 < 5.0 下调臂）──
        let mut idx = TextPostingIndex::new();
        for _ in 0..101 {
            idx.search("solo", 10);
        }
        idx.auto_tune();
        assert!((idx.params.k1 - 1.425).abs() < 1e-4, "k1 下调臂，got {}", idx.params.k1);

        // ── 连续两轮短查询下调收敛（0.95 复利，不触 0.5 下限）──
        idx.auto_tune(); // b 继续向 0.5 靠、k1 再 ×0.95
        assert!(idx.params.k1 < 1.425, "第二轮继续下调");
        assert!(idx.params.k1 > 0.5, "未触下限");
        assert!(idx.params.b > 0.4 && idx.params.b < 0.75, "b 向 0.5 靠拢且在域内");
    }
}

#[cfg(test)]
mod search_killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：collect_term_scores 的 IDF 公式数值锚
    /// （BM11 标准式 ln((n-df+0.5)/(df+0.5)+1)）；history 环形上限；
    /// with_params 保真；set_field_weight 经 insert_doc_fields 生效。
    #[test]
    fn killer_collect_term_scores_idf_anchor() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "alpha");            // alpha 独有
        idx.insert_doc(2, "alpha beta gamma"); // alpha+beta
        idx.insert_doc(3, "beta");             // beta 独有
        // beta df=2 n=3 → idf=ln(1.6)=0.470004；doc3 分 = idf×bm25(tf=1,len=1,avgdl=5/3)
        let scores = idx.collect_term_scores(&["alpha".to_string(), "beta".to_string()]);
        let n = 3.0f64;
        let idf_beta = ((n - 2.0 + 0.5) / (2.0 + 0.5) + 1.0).ln() as f32;
        // doc3: tf=1, len=1, avgdl=5/3 → norm=0.25+0.75×0.6=0.7; 因子=2.5/(1+1.5×0.7)
        let f3 = 2.5f32 / (1.0 + 1.5f32 * 0.7);
        assert!((scores[&3] - idf_beta * f3).abs() < 1e-4,
                "doc3 锚: {} vs {}", scores[&3], idf_beta * f3);
        // alpha df=2 同 idf_beta；doc1: len=1 → 同因子
        assert!((scores[&1] - idf_beta * f3).abs() < 1e-4, "doc1 alpha 锚");
        // doc2: 两 term 累加；len=3, avgdl=5/3 → norm=0.25+0.75×1.8=1.6; 因子=2.5/(1+2.4)
        let f2 = 2.5f32 / (1.0 + 1.5f32 * 1.6);
        assert!((scores[&2] - 2.0 * idf_beta * f2).abs() < 1e-4,
                "doc2 双 term 累加: {} vs {}", scores[&2], 2.0 * idf_beta * f2);
    }

    #[test]
    fn killer_history_cap_and_params_roundtrip() {
        let params = Bm25Params { k1: 2.0, b: 0.5, delta: 0.5, variant: Bm25Variant::BM25L };
        let mut idx = TextPostingIndex::with_params(params.clone());
        assert_eq!(idx.params.k1, 2.0);
        assert_eq!(idx.params.variant, Bm25Variant::BM25L);
        // 环形上限：1002 次 → history_len 稳定在 1000（MAX_QUERY_HISTORY）
        for i in 0..1002 {
            idx.search(&format!("q{i}"), 10);
        }
        assert_eq!(idx.history_len(), 1000, "环形队列上限");
        // record → predictor：instance 级预测器在 top-5 里能见到高频 term。
        // 并行测试下全局 ADAPTIVE_TOKENIZER 学习态会扩词表，避免跨测试依赖：
        // 喂高频词 30 次（远超其他测试可能引入的干扰频次），只断言含 "hot"。
        let mut idx2 = TextPostingIndex::new();
        idx2.insert_doc(1, "hot word here");
        for _ in 0..30 {
            idx2.search("hot", 10);
        }
        let pred = idx2.predicted_likely_terms();
        assert!(pred.iter().any(|t| t == "hot"), "高频查询 term 进预测: {pred:?}");
        // set_field_weight → sync_params 数据面一致
        idx2.set_field_weight("title", 3.0);
        assert_eq!(idx2.data.field_weights["title"], 3.0);
    }

    /// BM25F 行为锚（B 任务补盲）：`set_field_weight` 必须**端到端改变搜索排序**，
    /// 而非仅写入 `field_weights` 数据面。此前只断言了数据面
    /// (`field_weights["title"]==3.0`)，"权重 → tf 乘算 → 排名"的因果链从未被钉死——
    /// 这正是 pks-fulltext 长尾漏网变异体之一（权重被静默忽略的变异会存活）。
    ///
    /// 构造：title 字段权重 5.0，body 默认 1.0。
    ///   doc1 = {title:"apple", body:"zzz"}  → apple tf = 5（高权重字段命中）
    ///   doc2 = {title:"zzz",   body:"apple"} → apple tf = 1（低权重字段命中）
    /// 查 "apple"：doc1 必须排第一且分更高。
    /// 对照组（权重全 1.0）：两文档 apple tf 均为 1 → 分数相等，证明差异来自权重本身。
    #[test]
    fn bm25f_field_weight_changes_ranking() {
        let mut idx = TextPostingIndex::new();
        idx.set_field_weight("title", 5.0);
        let mut d1 = std::collections::HashMap::new();
        d1.insert("title".to_string(), "apple".to_string());
        d1.insert("body".to_string(), "zzz".to_string());
        idx.insert_doc_fields(1, &d1);
        let mut d2 = std::collections::HashMap::new();
        d2.insert("title".to_string(), "zzz".to_string());
        d2.insert("body".to_string(), "apple".to_string());
        idx.insert_doc_fields(2, &d2);

        let results = idx.search("apple", 10);
        let score_of = |id: u64| results.iter().find(|(d, _)| *d == id).map(|(_, s)| *s);
        let s1 = score_of(1).expect("doc1 应命中 apple");
        let s2 = score_of(2).expect("doc2 应命中 apple");
        // 高权重字段命中 → 排名更前、分数更高（tf=5 vs tf=1，norm/avgdl 相同）
        assert!(s1 > s2, "title 高权重应使 doc1 分更高: s1={s1} s2={s2}");
        assert_eq!(results[0].0, 1, "doc1 必须排第一");

        // 对照组：权重全部 1.0，apple tf 两文档均为 1 → 分数相等（差异仅来自权重）
        let mut ctrl = TextPostingIndex::new();
        ctrl.insert_doc_fields(1, &d1);
        ctrl.insert_doc_fields(2, &d2);
        let ctrl_results = ctrl.search("apple", 10);
        let c1 = ctrl_results.iter().find(|(d, _)| *d == 1).map(|(_, s)| *s).unwrap();
        let c2 = ctrl_results.iter().find(|(d, _)| *d == 2).map(|(_, s)| *s).unwrap();
        assert!((c1 - c2).abs() < 1e-4, "默认权重下两文档分数应相等: c1={c1} c2={c2}");
    }
}

#[cfg(test)]
mod params_killer_tests {
    use super::*;

    /// 补刀：with_params 四字段全保真 + sync_params 数据面同步。
    #[test]
    fn killer_with_params_all_fields() {
        let params = Bm25Params { k1: 2.0, b: 0.3, delta: 0.7, variant: Bm25Variant::BM25Plus };
        let mut idx = TextPostingIndex::with_params(params);
        assert_eq!(idx.params.k1, 2.0, "k1");
        assert_eq!(idx.params.b, 0.3, "b");
        assert_eq!(idx.params.delta, 0.7, "delta");
        assert!(matches!(idx.params.variant, Bm25Variant::BM25Plus), "variant");
        assert_eq!(idx.data.params.k1, 2.0, "data.params 同步");
        // sync_params：外部改 params 后 auto_tune 首步同步
        idx.params.k1 = 1.8;
        idx.auto_tune(); // 内部首步 sync_params 拷贝 self.params → data.params
        assert_eq!(idx.data.params.k1, 1.8, "sync_params 在 auto_tune 生效");
    }
}
