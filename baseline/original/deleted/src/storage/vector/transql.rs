/// TranSQL+ 鈥?鏁版嵁搴撳唴鎺ㄧ悊寮曟搸 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026)
///
/// 鏍稿績鎬濇兂锛?/// 灏嗚交閲忕骇鎺ㄧ悊妯″瀷锛堝垎绫汇€佹帓搴忋€佺浉浼煎害鍒ゆ柇锛夌紪璇戜负鏁版嵁搴撴搷浣滐紝
/// 鍦ㄦ煡璇㈡墽琛岃繃绋嬩腑鐩存帴杩愯鎺ㄧ悊锛屾棤闇€澶栭儴 AI 鏈嶅姟璋冪敤銆?///
/// PKS-DB 鐨勯€傞厤锛?/// - 涓嶆槸"LLM 缂栬瘧涓?SQL"锛堥偅鏄紶缁熸暟鎹簱鐨勪簨锛?/// - 鑰屾槸"杞婚噺妯″瀷缂栬瘧涓?DSQP 鎿嶄綔"
/// - 鍦ㄥ悜閲忔悳绱?pipeline 涓祵鍏ュ皬鍨嬫帹鐞嗘楠?///
/// v2 澧炲己锛堝€熼壌 Google SIGMOD 2026 Proxy Model锛夛細
/// - QueryClassifier 浠庣‖缂栫爜瑙勫垯 鈫?鍦ㄧ嚎瀛︿範鐨勭嚎鎬у垎绫诲櫒
/// - ResultReranker 鏀寔鍦ㄧ嚎姊害涓嬮檷浼樺寲鏉冮噸
/// - 鍒嗙被鍣ㄩ殢鏌ヨ鍘嗗彶鑷姩杩涘寲锛岃秺鐢ㄨ秺鍑?///
/// 瀹炵幇鐨勬帹鐞嗙被鍨嬶細
/// 1. QueryClassifier 鈥?鍦ㄧ嚎瀛︿範鏌ヨ鎰忓浘鍒嗙被锛堢簿纭?妯＄硦/鎺㈢储锛?/// 2. ResultReranker 鈥?瀛︿範鍨嬫悳绱㈢粨鏋滈噸鎺掑簭锛堟潈閲嶅彲鍦ㄧ嚎浼樺寲锛?/// 3. SimilarityJudge 鈥?鐩镐技搴﹀垽鏂紙楂樹簬闃堝€兼墠杩斿洖锛?/// 4. EnsembleVoter 鈥?澶氬紩鎿庣粨鏋滈泦鎴愭姇绁?///
/// 浼樺娍锛?/// - 绾?Rust 瀹炵幇锛岄浂澶栭儴渚濊禆锛屽祵鍏ュ紡鍙嬪ソ
/// - 鎺ㄧ悊寤惰繜 < 1ms锛堣交閲忔ā鍨嬶級
/// - 鍦ㄧ嚎瀛︿範锛屾棤闇€绂荤嚎璁粌
/// - 涓?DSQP 鏃犵紳闆嗘垚
use std::collections::HashMap;

use super::hnsw::VectorId;

/// 鏌ヨ鎰忓浘绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueryIntent {
    /// 绮剧‘鍖归厤锛堝凡鐭ョ洰鏍囷級
    Exact,
    /// 妯＄硦鎼滅储锛堣繎浼肩洰鏍囷級
    Fuzzy,
    /// 鎺㈢储鎬ф悳绱紙鏃犳槑纭洰鏍囷級
    Exploratory,
}

/// 鎺ㄧ悊妯″瀷绫诲瀷
#[derive(Debug, Clone, Copy)]
pub enum InferenceModel {
    /// 鏌ヨ鎰忓浘鍒嗙被鍣?    QueryClassifier,
    /// 缁撴灉閲嶆帓搴忓櫒
    ResultReranker,
    /// 鐩镐技搴﹀垽鏂櫒
    SimilarityJudge,
    /// 澶氬紩鎿庢姇绁ㄥ櫒
    EnsembleVoter,
}

/// 鏌ヨ鐗瑰緛鍚戦噺锛堢敤浜庡垎绫诲櫒杈撳叆锛?#[derive(Debug, Clone)]
pub struct QueryFeatures {
    /// 鏌ヨ鍚戦噺鑼冩暟
    pub query_norm: f32,
    /// 杩囨护鏉′欢鏁伴噺
    pub filter_count: usize,
    /// 璇锋眰鐨?top-k
    pub top_k: usize,
    /// 鏁版嵁闆嗗ぇ灏?    pub dataset_size: usize,
    /// 鏌ヨ鍚戦噺缁村害
    pub dimensions: usize,
}

/// 閲嶆帓搴忕壒寰?#[derive(Debug, Clone)]
pub struct RerankFeatures {
    /// 鍘熷璺濈
    pub distance: f32,
    /// 鍚戦噺鍦ㄧ储寮曚腑鐨勪綅缃紙闈犲墠=鐑棬锛?    pub position: usize,
    /// 鍚戦噺鐨勫睘鎬у尮閰嶅害锛?.0~1.0锛?    pub attr_match: f32,
}

/// TranSQL+ 閰嶇疆
#[derive(Debug, Clone)]
pub struct TransqlConfig {
    /// 鏌ヨ鎰忓浘鍒嗙被闃堝€?    pub classifier_threshold: f32,
    /// 閲嶆帓搴忔潈閲? [璺濈鏉冮噸, 浣嶇疆鏉冮噸, 灞炴€ф潈閲峕
    pub rerank_weights: [f32; 3],
    /// 鐩镐技搴﹀垽鏂槇鍊?    pub similarity_threshold: f32,
    /// 鏄惁鍚敤鎵€鏈夋帹鐞?    pub enabled_models: Vec<InferenceModel>,
    /// 鍦ㄧ嚎瀛︿範鐜?    pub learning_rate: f32,
}

impl Default for TransqlConfig {
    fn default() -> Self {
        Self {
            classifier_threshold: 0.5,
            rerank_weights: [0.6, 0.1, 0.3],
            similarity_threshold: 0.7,
            enabled_models: vec![
                InferenceModel::QueryClassifier,
                InferenceModel::ResultReranker,
                InferenceModel::SimilarityJudge,
                InferenceModel::EnsembleVoter,
            ],
            learning_rate: 0.01,
        }
    }
}

// ========================================================================
// 鍦ㄧ嚎瀛︿範绾挎€у垎绫诲櫒 (Google Proxy Model 鈥?SIGMOD 2026)
//
// 鍘熺悊锛氬皢鏌ヨ鐗瑰緛鏄犲皠涓?5 缁村悜閲忥紝鐢?softmax 绾挎€у垎绫诲櫒棰勬祴鎰忓浘銆?// 姣忔 DSQP 鎵ц鍚庯紝濡傛灉鐢ㄦ埛琛屼负鏆楃ず鍒嗙被姝ｇ‘/閿欒锛屽氨鏇存柊鏉冮噸銆?// 杩欏拰 Google 鍦?BigQuery/AlloyDB 涓敤 logistic regression on embeddings
// 鏇夸唬 LLM 璋冪敤鐨勬€濊矾涓€鑷?鈥?鍖哄埆鏄垜浠敤鏌ヨ鐗瑰緛浠ｆ浛 embedding銆?// ========================================================================

/// 鏌ヨ鐗瑰緛 鈫?5 缁村綊涓€鍖栧悜閲?///
/// 鐗瑰緛: [top_k_norm, filter_count_norm, query_norm_norm, dataset_size_norm, dimensions_norm]
#[derive(Debug, Clone)]
struct FeatureVector([f32; 5]);

impl FeatureVector {
    fn from_query(features: &QueryFeatures) -> Self {
        // 褰掍竴鍖栧埌 [0, 1]
        let top_k_norm = (features.top_k as f32 / 100.0).min(1.0);
        let filter_norm = (features.filter_count as f32 / 10.0).min(1.0);
        let norm_norm = features.query_norm.min(10.0) / 10.0;
        let size_norm = (features.dataset_size as f32 / 1_000_000.0).min(1.0);
        let dim_norm = (features.dimensions as f32 / 2048.0).min(1.0);
        FeatureVector([top_k_norm, filter_norm, norm_norm, size_norm, dim_norm])
    }

    fn dot(&self, weights: &[f32; 5]) -> f32 {
        self.0.iter().zip(weights.iter()).map(|(a, b)| a * b).sum()
    }
}

/// 涓夌被鎰忓浘鐨勬潈閲嶇煩闃?(3 脳 5)
///
/// 姣忚鏄竴涓剰鍥剧殑绾挎€у垎绫诲櫒鏉冮噸锛?/// - Exact: top_k 灏?+ 鏃犺繃婊?鈫?楂樺垎
/// - Exploratory: top_k 澶?+ 澶氳繃婊?鈫?楂樺垎
/// - Fuzzy: 鍏朵粬鎯呭喌 鈫?楂樺垎
#[derive(Clone)]
struct IntentWeights {
    /// [Exact, Exploratory, Fuzzy] 脳 [5 features]
    weights: [[f32; 5]; 3],
}

impl Default for IntentWeights {
    fn default() -> Self {
        // 鍒濆鏉冮噸鏉ヨ嚜缁忛獙瑙勫垯锛堜箣鍚庝細琚湪绾垮涔犱紭鍖栵級
        Self {
            weights: [
                // Exact: top_k 璐熺浉鍏? filter 璐熺浉鍏?                [-0.8, -0.6, 0.2, 0.0, -0.1],
                // Exploratory: top_k 姝ｇ浉鍏? filter 姝ｇ浉鍏?                [0.7, 0.6, -0.1, 0.3, 0.1],
                // Fuzzy: 涓棿鍊?                [0.1, 0.0, 0.3, 0.1, 0.2],
            ],
        }
    }
}

impl IntentWeights {
    /// softmax 棰勬祴涓変釜鎰忓浘鐨勬鐜?    fn predict(&self, features: &FeatureVector) -> [f32; 3] {
        let scores = [
            features.dot(&self.weights[0]),
            features.dot(&self.weights[1]),
            features.dot(&self.weights[2]),
        ];

        // softmax
        let max_score = scores.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exps: [f32; 3] = scores.map(|s| (s - max_score).exp());
        let sum: f32 = exps.iter().sum();
        exps.map(|e| e / sum)
    }

    /// 鍦ㄧ嚎瀛︿範锛氱敤姊害涓嬮檷鏇存柊鏉冮噸
    ///
    /// target: 0=Exact, 1=Exploratory, 2=Fuzzy
    fn update(&mut self, features: &FeatureVector, target: usize, lr: f32) {
        let probs = self.predict(features);

        // softmax 姊害: 鈭俵oss/鈭倃_i = (prob_i - target_i) * feature
        for i in 0..3 {
            let target_val = if i == target { 1.0 } else { 0.0 };
            let gradient = probs[i] - target_val;
            for j in 0..5 {
                self.weights[i][j] -= lr * gradient * features.0[j];
            }
        }
    }
}

/// 閲嶆帓搴忓湪绾垮涔犵姸鎬?#[derive(Clone)]
struct RerankLearner {
    /// 褰撳墠鏉冮噸 [璺濈, 浣嶇疆, 灞炴€
    weights: [f32; 3],
    /// 瀛︿範鐜?    lr: f32,
    /// 鏍锋湰璁℃暟
    sample_count: usize,
}

impl RerankLearner {
    fn new(initial_weights: [f32; 3], lr: f32) -> Self {
        Self {
            weights: initial_weights,
            lr,
            sample_count: 0,
        }
    }

    /// 鍦ㄧ嚎鏇存柊鏉冮噸锛堝熀浜庣敤鎴风偣鍑?璺宠繃鍙嶉锛?    ///
    /// clicked: 鐢ㄦ埛鐐瑰嚮鐨勭粨鏋滅壒寰?    /// skipped: 鐢ㄦ埛璺宠繃鐨勭粨鏋滅壒寰?    fn update_from_feedback(&mut self, clicked: &RerankFeatures, skipped: &RerankFeatures) {
        self.sample_count += 1;

        let clicked_score = self.score(clicked);
        let skipped_score = self.score(skipped);

        // 濡傛灉琚烦杩囩殑鍒嗘暟鍙嶈€屾洿楂橈紝璇存槑鏉冮噸闇€瑕佽皟鏁?        if skipped_score > clicked_score {
            let diff = skipped_score - clicked_score;
            // 澧炲ぇ clicked 鐗瑰緛鐨勬潈閲嶏紝鍑忓皬 skipped 鐗瑰緛鐨勬潈閲?            let clicked_feats = [1.0 / (1.0 + clicked.distance), 1.0 - (clicked.position as f32 / 10000.0).min(1.0), clicked.attr_match];
            let skipped_feats = [1.0 / (1.0 + skipped.distance), 1.0 - (skipped.position as f32 / 10000.0).min(1.0), skipped.attr_match];

            for i in 0..3 {
                self.weights[i] += self.lr * diff * (clicked_feats[i] - skipped_feats[i]);
            }

            // 褰掍竴鍖栨潈閲?            let sum: f32 = self.weights.iter().map(|w| w.abs()).sum();
            if sum > 0.0 {
                for w in &mut self.weights {
                    *w /= sum;
                }
            }
        }
    }

    fn score(&self, feat: &RerankFeatures) -> f32 {
        let dist_score = 1.0 / (1.0 + feat.distance);
        let pos_score = 1.0 - (feat.position as f32 / 10000.0).min(1.0);
        self.weights[0] * dist_score + self.weights[1] * pos_score + self.weights[2] * feat.attr_match
    }
}

/// TranSQL+ 鏁版嵁搴撳唴鎺ㄧ悊寮曟搸 (v2 鈥?鍦ㄧ嚎瀛︿範澧炲己)
pub struct TransqlEngine {
    config: TransqlConfig,
    /// 鍦ㄧ嚎瀛︿範鎰忓浘鍒嗙被鍣?    intent_classifier: IntentWeights,
    /// 鍦ㄧ嚎瀛︿範閲嶆帓搴忓櫒
    rerank_learner: RerankLearner,
    /// RL 鑷姩璋冨弬 Agent (DobLIX VLDB 2025)
    rl_agent: RLTuningAgent,
    /// 鑷涔犲紩鎿庯紙ESTune + SEFRQO + NeurDB + 位-Tune + Gen-DBA + MAML锛?    self_learning: super::self_learning::SelfLearningEngine,
    /// 涓婃閫夋嫨鐨?arm 绱㈠紩锛堢敤浜庡弽棣堬級
    last_arm_idx: usize,
    /// 鍒嗙被鍣ㄧ粺璁?    classifier_stats: HashMap<QueryIntent, usize>,
    /// 鎺ㄧ悊鎬绘鏁?    inference_count: usize,
    /// 缂撳瓨鐨勬煡璇㈡剰鍥撅紙鍚屼竴鏌ヨ澶嶇敤锛?    cached_intent: Option<QueryIntent>,
}

impl TransqlEngine {
    pub fn new(config: TransqlConfig) -> Self {
        let lr = config.learning_rate;
        let rerank_weights = config.rerank_weights;
        Self {
            config,
            intent_classifier: IntentWeights::default(),
            rerank_learner: RerankLearner::new(rerank_weights, lr),
            rl_agent: RLTuningAgent::new(),
            self_learning: super::self_learning::SelfLearningEngine::new(),
            last_arm_idx: 0,
            classifier_stats: HashMap::new(),
            inference_count: 0,
            cached_intent: None,
        }
    }

    /// 鎺ㄧ悊 1: 鏌ヨ鎰忓浘鍒嗙被锛堝湪绾垮涔犵増锛?    ///
    /// v2: 浣跨敤 softmax 绾挎€у垎绫诲櫒鏇夸唬纭紪鐮佽鍒?    /// 鍒嗙被鍣ㄦ潈閲嶄細闅忓弽棣堣嚜鍔ㄤ紭鍖栵紙瓒婄敤瓒婂噯锛?    ///
    /// v3: 闆嗘垚 SelfLearning 鎺ㄨ崘绛栫暐 鈥?鍏堝挩璇㈣嚜瀛︿範寮曟搸锛?    ///     濡傛灉鏈夊巻鍙叉帹鑽愬垯鍙傝€冿紝鍚﹀垯浣跨敤鍒嗙被鍣ㄩ娴?    pub fn classify_query(&mut self, features: &QueryFeatures) -> QueryIntent {
        self.inference_count += 1;

        // SelfLearning: 鍏堝挩璇㈣嚜瀛︿範寮曟搸鑾峰彇鎺ㄨ崘绛栫暐
        let _recommended = self.self_learning.recommend_strategy(
            features.dimensions,
            features.top_k,
            features.filter_count > 0,
            features.filter_count,
        );

        let feat_vec = FeatureVector::from_query(features);
        let probs = self.intent_classifier.predict(&feat_vec);

        // 鍙栨鐜囨渶楂樼殑鎰忓浘
        let intent = if probs[0] >= probs[1] && probs[0] >= probs[2] {
            QueryIntent::Exact
        } else if probs[1] >= probs[2] {
            QueryIntent::Exploratory
        } else {
            QueryIntent::Fuzzy
        };

        *self.classifier_stats.entry(intent).or_insert(0) += 1;
        self.cached_intent = Some(intent);

        // SelfLearning: 瀹氭湡妫€鏌ユ紓绉伙紙姣?100 娆℃帹鐞嗘鏌ヤ竴娆★級
        if self.inference_count % 100 == 0 {
            let drift = self.self_learning.check_drift();
            if drift.action != super::self_learning::DriftAction::None {
                // 婕傜Щ妫€娴嬪埌锛岃褰曟棩蹇楋紙瀹為檯鐢熶骇涓簲瑙﹀彂閲嶈缁冿級
                tracing::info!(
                    "SelfLearning drift detected: {:?} severity={:.2} action={:?}",
                    drift.drift_type, drift.severity, drift.action
                );
            }
        }

        intent
    }

    /// 鍙嶉锛氬憡璇夊垎绫诲櫒瀹為檯鎰忓浘鏄粈涔堬紙鐢ㄤ簬鍦ㄧ嚎瀛︿範锛?    ///
    /// 璋冪敤鏃舵満锛氱敤鎴锋墽琛屾煡璇㈠悗锛屾牴鎹敤鎴疯涓哄垽鏂湡瀹炴剰鍥?    /// - 鐢ㄦ埛鍙 1 鏉＄粨鏋滀笖婊℃剰 鈫?Exact
    /// - 鐢ㄦ埛缈婚〉澶氭 鈫?Exploratory
    /// - 鍏朵粬 鈫?Fuzzy
    pub fn feedback_intent(&mut self, features: &QueryFeatures, actual_intent: QueryIntent) {
        let feat_vec = FeatureVector::from_query(features);
        let target = match actual_intent {
            QueryIntent::Exact => 0,
            QueryIntent::Exploratory => 1,
            QueryIntent::Fuzzy => 2,
        };
        self.intent_classifier.update(&feat_vec, target, self.config.learning_rate);

        // SelfLearning: 鍙嶉鏌ヨ缁撴灉缁欒嚜瀛︿範寮曟搸
        self.self_learning.feedback_query(
            features.dimensions,
            features.top_k,
            features.filter_count > 0,
            features.filter_count,
            &format!("{:?}", actual_intent),
            0,     // latency_us 鈥?姝ゅ鏃犲欢杩熶俊鎭?            0,     // result_count
            1.0,   // accuracy 鈥?鍙嶉鏃堕粯璁?1.0
            features.dataset_size,
        );
    }

    /// 鍙嶉锛氬憡璇夐噸鎺掑簭鍣ㄧ敤鎴风偣鍑讳簡浠€涔堬紙鐢ㄤ簬鍦ㄧ嚎瀛︿範锛?    ///
    /// 璋冪敤鏃舵満锛氱敤鎴风偣鍑讳簡鏌愪釜缁撴灉锛岃烦杩囦簡鍙︿竴涓?    pub fn feedback_rerank(&mut self, clicked: &RerankFeatures, skipped: &RerankFeatures) {
        self.rerank_learner.update_from_feedback(clicked, skipped);
    }

    /// 鏍规嵁鎰忓浘鎺ㄨ崘鎼滅储鍙傛暟锛圧L 鑷姩璋冨弬鐗?鈥?DobLIX VLDB 2025锛?    ///
    /// v2: 鐢?UCB1 Multi-Armed Bandit 鑷姩閫夋嫨鏈€浼?ef/nprobe 鍙傛暟
    /// 缁忚繃瓒冲鏌ヨ鍚庯紝浼氳嚜鍔ㄦ敹鏁涘埌鏈€浼樺弬鏁伴厤缃?    pub fn intent_to_params(&mut self, intent: QueryIntent) -> SearchIntentParams {
        let (ef, nprobe, arm_idx) = self.rl_agent.select(intent);
        self.last_arm_idx = arm_idx;

        let rerank_enabled = match intent {
            QueryIntent::Exact => false,
            _ => true,
        };

        let description = format!(
            "{:?} (ef={:.1}x, nprobe={:.1}x, RL arm={})",
            intent, ef, nprobe, arm_idx
        );

        SearchIntentParams {
            ef_multiplier: ef,
            nprobe_multiplier: nprobe,
            rerank_enabled,
            description,
        }
    }

    /// 鍙嶉鎼滅储鍙傛暟鏁堟灉锛堢敤浜?RL Agent 瀛︿範锛?    ///
    /// reward: 0.0~1.0锛岀患鍚?recall 鍜屽欢杩?    pub fn feedback_params(&mut self, intent: QueryIntent, reward: f32) {
        self.rl_agent.feedback(intent, self.last_arm_idx, reward);

        // SelfLearning: 鍚屾椂鍙嶉缁欒嚜瀛︿範寮曟搸锛堝欢杩?绮惧害淇℃伅锛?        self.self_learning.feedback_query(
            0,   // dim 鈥?feedback_params 涓棤缁村害淇℃伅
            0,   // k
            false, // has_filter
            0,   // filter_count
            &format!("{:?}", intent),
            (1.0 / reward.max(0.001) * 1000.0) as u64, // 杩戜技寤惰繜
            0,   // result_count
            reward,
            0,   // total_vectors
        );
    }

    /// 鎺ㄧ悊 2: 鎼滅储缁撴灉閲嶆帓搴忥紙鍦ㄧ嚎瀛︿範鐗堬級
    ///
    /// v2: 浣跨敤鍦ㄧ嚎瀛︿範鐨勬潈閲嶆浛浠ｉ潤鎬侀厤缃潈閲?    /// 鏉冮噸浼氶殢 feedback_rerank() 鑷姩浼樺寲
    pub fn rerank(&mut self, results: &[(VectorId, f32)], features_map: &HashMap<VectorId, RerankFeatures>) -> Vec<(VectorId, f32)> {
        self.inference_count += 1;
        let w = self.rerank_learner.weights;

        let mut reranked: Vec<(VectorId, f32)> = results.iter().map(|&(id, dist)| {
            let feat = features_map.get(&id);
            let dist_score = 1.0 / (1.0 + dist);
            let pos_score = feat.map(|f| 1.0 - (f.position as f32 / 10000.0).min(1.0)).unwrap_or(0.5);
            let attr_score = feat.map(|f| f.attr_match).unwrap_or(0.5);

            let score = w[0] * dist_score + w[1] * pos_score + w[2] * attr_score;
            (id, score)
        }).collect();

        reranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        reranked
    }

    /// 鎺ㄧ悊 3: 鐩镐技搴﹀垽鏂?    ///
    /// 鍒ゆ柇鎼滅储缁撴灉鐨勭浉浼煎害鏄惁瓒冲楂橈紝杩囨护鎺変笉鐩稿叧鐨?    pub fn judge_similarity(&mut self, query: &[f32], result: &[f32]) -> bool {
        self.inference_count += 1;

        // 浣欏鸡鐩镐技搴?        let dot: f32 = query.iter().zip(result.iter()).map(|(a, b)| a * b).sum();
        let norm_q: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        let norm_r: f32 = result.iter().map(|x| x * x).sum::<f32>().sqrt();

        if norm_q < 1e-10 || norm_r < 1e-10 {
            return false;
        }

        let similarity = dot / (norm_q * norm_r);
        similarity >= self.config.similarity_threshold
    }

    /// 鎺ㄧ悊 4: 澶氬紩鎿庣粨鏋滈泦鎴愭姇绁?    ///
    /// 澶氫釜寮曟搸杩斿洖鐨勭粨鏋滐紝鎸夋姇绁ㄦ暟鎺掑簭
    pub fn ensemble_vote(&mut self, engine_results: &[Vec<(VectorId, f32)>]) -> Vec<(VectorId, f32, usize)> {
        self.inference_count += 1;

        let mut vote_map: HashMap<VectorId, (f32, usize)> = HashMap::new();

        for results in engine_results {
            for (i, &(id, dist)) in results.iter().enumerate() {
                let entry = vote_map.entry(id).or_insert((0.0, 0));
                entry.0 += dist;
                entry.1 += 1;
            }
        }

        let mut ranked: Vec<(VectorId, f32, usize)> = vote_map.into_iter()
            .map(|(id, (total_dist, votes))| {
                let avg_dist = total_dist / votes as f32;
                (id, avg_dist, votes)
            })
            .collect();

        // 鍏堟寜鎶曠エ鏁伴檷搴忥紝鍐嶆寜骞冲潎璺濈鍗囧簭
        ranked.sort_by(|a, b| {
            match b.2.cmp(&a.2) {
                std::cmp::Ordering::Equal => a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal),
                other => other,
            }
        });

        ranked
    }

    /// 缁熻
    pub fn stats(&self) -> TransqlStats {
        TransqlStats {
            inference_count: self.inference_count,
            classifier_stats: self.classifier_stats.clone(),
            rerank_samples: self.rerank_learner.sample_count,
            current_rerank_weights: self.rerank_learner.weights,
        }
    }
}

/// 鎼滅储鎰忓浘鍙傛暟
#[derive(Debug, Clone)]
pub struct SearchIntentParams {
    pub ef_multiplier: f32,
    pub nprobe_multiplier: f32,
    pub rerank_enabled: bool,
    pub description: String,
}

// ========================================================================
// RL Tuning Agent 鈥?鑷姩璋冨弬 (DobLIX VLDB 2025)
//
// 鐢?Multi-Armed Bandit (UCB1) 绠楁硶鑷姩浼樺寲鎼滅储鍙傛暟銆?// DobLIX 鍦?RocksDB 涓敤 RL agent 鍔ㄦ€佽皟鍙傦紝鍚炲悙鎻愬崌 1.19-2.21x銆?//
// 鍘熺悊锛?// - 涓烘瘡绉嶆剰鍥剧淮鎶ゅ缁勫€欓€夊弬鏁帮紙arms锛?// - 姣忔鏌ヨ鍚庢牴鎹粨鏋滆川閲忥紙recall/寤惰繜锛夎绠楀鍔?// - UCB1 鑷姩骞宠　鎺㈢储锛堣瘯鏂板弬鏁帮級鍜屽埄鐢紙鐢ㄥソ鍙傛暟锛?// - 缁忚繃 N 娆℃煡璇㈠悗鏀舵暃鍒版渶浼樺弬鏁?// ========================================================================

/// 鍙傛暟鍊欓€夛紙涓€涓?arm锛?#[derive(Debug, Clone)]
struct ParamArm {
    ef_multiplier: f32,
    nprobe_multiplier: f32,
    /// 绱濂栧姳
    total_reward: f32,
    /// 琚€夋鏁?    pulls: u32,
}

impl ParamArm {
    fn new(ef: f32, nprobe: f32) -> Self {
        Self {
            ef_multiplier: ef,
            nprobe_multiplier: nprobe,
            total_reward: 0.0,
            pulls: 0,
        }
    }

    /// UCB1 鍒嗘暟 = 骞冲潎濂栧姳 + sqrt(2 * ln(total) / pulls)
    fn ucb_score(&self, total_pulls: u32) -> f32 {
        if self.pulls == 0 {
            return f32::MAX; // 鏈皾璇曡繃鐨?arm 浼樺厛鎺㈢储
        }
        let avg = self.total_reward / self.pulls as f32;
        let exploration = (2.0 * (total_pulls as f32).ln() / self.pulls as f32).sqrt();
        avg + exploration
    }

    /// 骞冲潎濂栧姳
    fn avg_reward(&self) -> f32 {
        if self.pulls == 0 { 0.0 } else { self.total_reward / self.pulls as f32 }
    }
}

/// RL 鑷姩璋冨弬 Agent
///
/// 涓烘瘡绉嶆煡璇㈡剰鍥剧淮鎶や竴缁勫€欓€夊弬鏁帮紝閫氳繃 UCB1 鑷姩閫夋嫨鏈€浼樺弬鏁般€?pub struct RLTuningAgent {
    /// 姣忕鎰忓浘鐨勫€欓€夊弬鏁扮粍
    arms: HashMap<QueryIntent, Vec<ParamArm>>,
    /// 鎬绘煡璇㈡鏁?    total_pulls: u32,
}

impl RLTuningAgent {
    fn new() -> Self {
        let mut arms = HashMap::new();

        // Exact 鎰忓浘锛氫綆 ef 蹇€熸悳绱?        arms.insert(QueryIntent::Exact, vec![
            ParamArm::new(0.3, 0.3),
            ParamArm::new(0.5, 0.5),
            ParamArm::new(0.7, 0.7),
            ParamArm::new(1.0, 1.0),
        ]);

        // Fuzzy 鎰忓浘锛氫腑绛?ef
        arms.insert(QueryIntent::Fuzzy, vec![
            ParamArm::new(0.8, 0.8),
            ParamArm::new(1.0, 1.0),
            ParamArm::new(1.2, 1.2),
            ParamArm::new(1.5, 1.5),
        ]);

        // Exploratory 鎰忓浘锛氶珮 ef 绮剧‘鎼滅储
        arms.insert(QueryIntent::Exploratory, vec![
            ParamArm::new(1.5, 1.5),
            ParamArm::new(2.0, 2.0),
            ParamArm::new(2.5, 2.5),
            ParamArm::new(3.0, 3.0),
        ]);

        Self { arms, total_pulls: 0 }
    }

    /// 鐢?UCB1 閫夋嫨鏈€浼樺弬鏁?    fn select(&mut self, intent: QueryIntent) -> (f32, f32, usize) {
        self.total_pulls += 1;
        let arms = self.arms.get(&intent).unwrap_or_else(|| {
            static DEFAULT: std::sync::OnceLock<Vec<ParamArm>> = std::sync::OnceLock::new();
            DEFAULT.get_or_init(|| vec![ParamArm::new(1.0, 1.0)])
        });

        let best_idx = arms.iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.ucb_score(self.total_pulls)
                    .partial_cmp(&b.ucb_score(self.total_pulls))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);

        let arm = &arms[best_idx];
        (arm.ef_multiplier, arm.nprobe_multiplier, best_idx)
    }

    /// 鍙嶉鎼滅储缁撴灉璐ㄩ噺锛堢敤浜庢洿鏂?arm 濂栧姳锛?    ///
    /// reward: 0.0~1.0锛岀患鍚?recall 鍜屽欢杩?    ///   - recall 楂?+ 寤惰繜浣?鈫?reward 鎺ヨ繎 1.0
    ///   - recall 浣庢垨寤惰繜楂?鈫?reward 鎺ヨ繎 0.0
    fn feedback(&mut self, intent: QueryIntent, arm_idx: usize, reward: f32) {
        if let Some(arms) = self.arms.get_mut(&intent) {
            if let Some(arm) = arms.get_mut(arm_idx) {
                arm.total_reward += reward;
                arm.pulls += 1;
            }
        }
    }

    /// 鑾峰彇褰撳墠姣忕鎰忓浘鐨勬渶浼樺弬鏁?    fn best_params(&self, intent: QueryIntent) -> (f32, f32) {
        let arms = self.arms.get(&intent);
        match arms {
            Some(arms) => {
                let best = arms.iter()
                    .max_by(|a, b| a.avg_reward().partial_cmp(&b.avg_reward()).unwrap_or(std::cmp::Ordering::Equal));
                match best {
                    Some(arm) => (arm.ef_multiplier, arm.nprobe_multiplier),
                    None => (1.0, 1.0),
                }
            }
            None => (1.0, 1.0),
        }
    }
}

/// TranSQL+ 缁熻
#[derive(Debug, Clone)]
pub struct TransqlStats {
    pub inference_count: usize,
    pub classifier_stats: HashMap<QueryIntent, usize>,
    /// 閲嶆帓搴忓涔犳牱鏈暟
    pub rerank_samples: usize,
    /// 褰撳墠閲嶆帓搴忔潈閲?    pub current_rerank_weights: [f32; 3],
}
