// ========================================================================
// 瀛︿範绱㈠紩澧炲己妯″潡 (澶氳鏂囧疄鐜?
//
// - PiecewiseLinearIndex: DobLIX VLDB 2025 + ALEX SIGMOD 2020
// - LippIndex: SIGMOD 2021
// - HybridIndexRouter: HIRE 2025
// - TinyInferenceModel: SRM 钂搁浼樺寲
// ========================================================================

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::RwLock;

use crate::storage::vector::quake_adaptive::{QueryRange, QueryWorkloadPredictor};

// ========================================================================
// PiecewiseLinearIndex 鈥?鍒嗘绾挎€у涔犵储寮?(DobLIX VLDB 2025 + ALEX SIGMOD 2020)
// ========================================================================

/// 绾挎€ф
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinearSegment {
    pub key_start: f64,
    pub key_end: f64,
    pub slope: f64,
    pub intercept: f64,
    pub min_error: i64,
    pub max_error: i64,
}

/// 鍒嗘绾挎€у涔犵储寮曟ā鍨?#[derive(Debug, Serialize, Deserialize)]
pub struct PiecewiseLinearIndex {
    segments: Vec<LinearSegment>,
    max_error: i64,
    trained_samples: usize,
    /// LAI v2 鏌ヨ璐熻浇棰勬祴鍣紙arXiv 2025锛?    #[serde(skip, default = "default_predictor")]
    predictor: RwLock<QueryWorkloadPredictor>,
}

impl Clone for PiecewiseLinearIndex {
    fn clone(&self) -> Self {
        Self {
            segments: self.segments.clone(),
            max_error: self.max_error,
            trained_samples: self.trained_samples,
            predictor: RwLock::new(QueryWorkloadPredictor::new()),
        }
    }
}

fn default_predictor() -> RwLock<QueryWorkloadPredictor> {
    RwLock::new(QueryWorkloadPredictor::new())
}

impl PiecewiseLinearIndex {
    pub fn new(max_error: i64) -> Self {
        Self {
            segments: Vec::new(),
            max_error,
            trained_samples: 0,
            predictor: RwLock::new(QueryWorkloadPredictor::new()),
        }
    }

    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        if keys.is_empty() {
            return;
        }
        self.segments.clear();
        self.trained_samples = keys.len();
        let n = keys.len();
        let mut i = 0;
        while i < n {
            let end_idx = (i + 1).min(n - 1);
            let slope = if (keys[end_idx] - keys[i]).abs() > 1e-15 {
                (positions[end_idx] as f64 - positions[i] as f64) / (keys[end_idx] - keys[i])
            } else {
                0.0
            };
            let intercept = positions[i] as f64 - slope * keys[i];
            let mut min_err = 0i64;
            let mut max_err = 0i64;
            for j in i..=end_idx {
                let err = (slope * keys[j] + intercept - positions[j] as f64).round() as i64;
                min_err = min_err.min(err);
                max_err = max_err.max(err);
            }
            self.segments.push(LinearSegment {
                key_start: keys[i],
                key_end: keys[end_idx],
                slope,
                intercept,
                min_error: min_err,
                max_error: max_err,
            });
            i = end_idx + 1;
        }
    }

    pub fn predict(&self, key: f64) -> (u64, i64) {
        if self.segments.is_empty() {
            return (0, 0);
        }

        // LAI v2: 璁板綍鏌ヨ鑼冨洿骞舵鏌ラ娴?        {
            let mut pred = self.predictor.write().unwrap();
            let range = QueryRange {
                low: key as f32 - 1.0,
                high: key as f32 + 1.0,
            };
            pred.check_prediction(range);
            pred.record_query(range);
        }

        let idx = match self.segments.binary_search_by(|s| {
            if key < s.key_start {
                std::cmp::Ordering::Greater
            } else if key > s.key_end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            Ok(i) => i,
            Err(i) => i.min(self.segments.len() - 1),
        };
        let seg = &self.segments[idx];
        let pos = (seg.slope * key + seg.intercept).round() as i64;
        let err = seg.max_error.abs().max(seg.min_error.abs());
        (pos.max(0) as u64, err)
    }

    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }
    pub fn trained_samples(&self) -> usize {
        self.trained_samples
    }

    /// LAI v2: 棰勬祴涓嬩竴涓煡璇㈣寖鍥达紙鐢ㄤ簬棰勬瀯寤虹储寮曞尯鍩燂級
    pub fn predict_next_range(&self) -> Option<QueryRange> {
        self.predictor.write().unwrap().predict()
    }

    /// LAI v2: 鑾峰彇棰勬祴鍑嗙‘鐜?    pub fn prediction_accuracy(&self) -> f32 {
        self.predictor.read().unwrap().accuracy()
    }
}

// ========================================================================
// LippIndex 鈥?娑堥櫎 last-mile search (SIGMOD 2021)
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LippIndex {
    pla: PiecewiseLinearIndex,
    exact_map: HashMap<u64, u64>,
    exact_hits: u64,
    total_lookups: u64,
}

impl LippIndex {
    pub fn new(max_error: i64) -> Self {
        Self {
            pla: PiecewiseLinearIndex::new(max_error),
            exact_map: HashMap::new(),
            exact_hits: 0,
            total_lookups: 0,
        }
    }

    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        self.pla.train(keys, positions);
        for i in 0..keys.len() {
            let (pred, err) = self.pla.predict(keys[i]);
            if err == 0 && pred == positions[i] {
                self.exact_map.insert(keys[i].to_bits(), positions[i]);
            }
        }
    }

    pub fn lookup(&mut self, key: f64) -> (u64, bool) {
        self.total_lookups += 1;
        if let Some(&pos) = self.exact_map.get(&key.to_bits()) {
            self.exact_hits += 1;
            return (pos, false);
        }
        let (pos, _) = self.pla.predict(key);
        (pos, true)
    }

    pub fn exact_hit_rate(&self) -> f64 {
        if self.total_lookups == 0 {
            0.0
        } else {
            self.exact_hits as f64 / self.total_lookups as f64
        }
    }
}

// ========================================================================
// HybridIndexRouter 鈥?鑷€傚簲鍒囨崲瀛︿範绱㈠紩 vs 浼犵粺绱㈠紩 (HIRE 2025)
// ========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum IndexStrategy {
    Learned,
    BinarySearch,
}

pub struct HybridIndexRouter {
    learned_indexes: HashMap<String, PiecewiseLinearIndex>,
    strategies: HashMap<String, IndexStrategy>,
}

impl HybridIndexRouter {
    pub fn new() -> Self {
        Self {
            learned_indexes: HashMap::new(),
            strategies: HashMap::new(),
        }
    }

    pub fn train_field(&mut self, field: &str, keys: &[f64], positions: &[u64], max_error: i64) {
        let mut pla = PiecewiseLinearIndex::new(max_error);
        pla.train(keys, positions);
        let strategy = if pla.segment_count() < keys.len() / 10 + 1 {
            IndexStrategy::Learned
        } else {
            IndexStrategy::BinarySearch
        };
        self.strategies.insert(field.to_string(), strategy);
        self.learned_indexes.insert(field.to_string(), pla);
    }

    pub fn get_strategy(&self, field: &str) -> IndexStrategy {
        self.strategies
            .get(field)
            .copied()
            .unwrap_or(IndexStrategy::BinarySearch)
    }
}

// ========================================================================
// HIRE 娣峰悎瀛︿範绱㈠紩 (SIGMOD 2026)
//
// 鏍稿績鎬濇兂锛?// - 瀛︿範绱㈠紩锛圥LA/LIPP锛夊鐞嗗父瑙佹煡璇紝閫熷害鏋佸揩
// - 浣嗗湪鏋佺鎯呭喌涓嬶紙灏惧欢杩燂級鐢ㄤ紶缁?B+鏍戠粨鏋勪繚搴?// - 娣峰悎宸ヤ綔璐熻浇鍚炲悙鎻愬崌 41.7x锛屽熬寤惰繜闄?98%
//
// 瀹炵幇锛?// - LearnedLayer: PLA 棰勬祴浣嶇疆锛堝揩閫熻矾寰勶級
// - FallbackLayer: 浜屽垎鎼滅储淇濆簳锛堢ǔ瀹氳矾寰勶級
// - 褰?PLA 棰勬祴璇樊瓒呰繃闃堝€?鈫?鑷姩闄嶇骇鍒颁簩鍒嗘悳绱?// - 闈為樆濉炲啀鏍″噯锛氬悗鍙伴噸鏂拌缁?PLA锛屼笉褰卞搷鏌ヨ
// ========================================================================

/// HIRE 娣峰悎绱㈠紩 鈥?瀛︿範绱㈠紩 + 浼犵粺淇濆簳
#[derive(Debug, Clone)]
pub struct HireIndex {
    /// PLA 瀛︿範灞?    learned_layer: PiecewiseLinearIndex,
    /// 鏄惁宸插畬鎴愯缁?    trained: bool,
    /// 棰勬祴璇樊闃堝€硷紙瓒呰繃姝ゅ€奸檷绾у埌浜屽垎锛?    error_threshold: i64,
    /// 涓婃闄嶇骇鍒颁簩鍒嗘悳绱㈢殑娆℃暟
    fallback_count: u64,
    /// 鎬绘煡璇㈡鏁?    total_queries: u64,
    /// 闄嶇骇鐜囷紙杩囬珮瑙﹀彂鍐嶆牎鍑嗭級
    fallback_rate_threshold: f32,
    /// 闇€瑕佸啀鏍″噯
    needs_recalibration: bool,
}

impl HireIndex {
    pub fn new(max_error: i64) -> Self {
        Self {
            learned_layer: PiecewiseLinearIndex::new(max_error),
            trained: false,
            error_threshold: max_error * 3,
            fallback_count: 0,
            total_queries: 0,
            fallback_rate_threshold: 0.1, // 瓒呰繃 10% 闄嶇骇鐜?鈫?鍐嶆牎鍑?            needs_recalibration: false,
        }
    }

    /// 璁粌 HIRE 绱㈠紩
    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        self.learned_layer.train(keys, positions);
        self.trained = true;
        self.fallback_count = 0;
        self.total_queries = 0;
        self.needs_recalibration = false;
    }

    /// HIRE 娣峰悎鏌ヨ锛歅LA 棰勬祴 + 璇樊妫€娴?+ 浜屽垎淇濆簳
    ///
    /// 杩斿洖 (棰勬祴浣嶇疆, 鏄惁浣跨敤浜嗗涔犵储寮?
    pub fn lookup(&mut self, key: f64, keys: &[f64]) -> (usize, bool) {
        self.total_queries += 1;

        if !self.trained {
            return (Self::binary_search(keys, key), false);
        }

        let (predicted_pos, error) = self.learned_layer.predict(key);

        // 璇樊鍦ㄥ彲鎺ュ彈鑼冨洿 鈫?浣跨敤瀛︿範绱㈠紩
        if error.abs() <= self.error_threshold {
            let pos = predicted_pos as usize;
            return (pos.min(keys.len().saturating_sub(1)), true);
        }

        // 璇樊杩囧ぇ 鈫?闄嶇骇鍒颁簩鍒嗘悳绱紙淇濆簳锛?        self.fallback_count += 1;
        self.check_recalibration();
        (Self::binary_search(keys, key), false)
    }

    /// 妫€鏌ユ槸鍚﹂渶瑕佸啀鏍″噯
    fn check_recalibration(&mut self) {
        if self.total_queries < 100 {
            return;
        }
        let fallback_rate = self.fallback_count as f32 / self.total_queries as f32;
        if fallback_rate > self.fallback_rate_threshold {
            self.needs_recalibration = true;
        }
    }

    /// 鏄惁闇€瑕佸啀鏍″噯锛堣皟鐢ㄦ柟搴斿畾鏈熸鏌ュ苟閲嶈缁冿級
    pub fn should_recalibrate(&self) -> bool {
        self.needs_recalibration
    }

    /// 鑾峰彇缁熻淇℃伅
    pub fn stats(&self) -> (u64, u64, f32) {
        let rate = if self.total_queries > 0 {
            self.fallback_count as f32 / self.total_queries as f32
        } else {
            0.0
        };
        (self.total_queries, self.fallback_count, rate)
    }

    fn binary_search(keys: &[f64], key: f64) -> usize {
        match keys.binary_search_by(|k| k.partial_cmp(&key).unwrap_or(std::cmp::Ordering::Equal)) {
            Ok(i) => i,
            Err(i) => i.min(keys.len().saturating_sub(1)),
        }
    }
}

// ========================================================================
// Self-Designing Learned Index (SIGMOD 2026, NUS)
//
// 鏍稿績鎬濇兂锛?// - 鑷姩鎼滅储鏈€浼樼储寮曠粨鏋勶紝鏃犻渶浜哄伐鎸囧畾
// - 鍊欓€夛細PLA / LIPP / 绾挎€?/ B+鏍戯紙浜屽垎锛?// - 鐢ㄥ皯閲忔牱鏈瘎浼版瘡绉嶅€欓€夌殑棰勬祴璇樊鍜屽唴瀛樺紑閿€
// - 鑷姩閫夋嫨鏈€浼樻柟妗?// ========================================================================

/// 绱㈠紩绫诲瀷鍊欓€?#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IndexType {
    Pla,
    Lipp,
    Linear,
    BinarySearch,
}

/// 绱㈠紩璇勪及缁撴灉
#[derive(Debug, Clone)]
struct IndexEvalResult {
    index_type: IndexType,
    avg_error: f64,
    memory_bytes: usize,
    score: f64, // 缁煎悎寰楀垎锛堣宸?* 鏉冮噸 + 鍐呭瓨 * 鏉冮噸锛?}

/// Self-Designing 鑷姩绱㈠紩閫夋嫨鍣?#[derive(Debug, Clone)]
pub struct SelfDesigningIndex {
    /// 閫夋嫨鐨勬渶浼樼储寮曠被鍨?    selected: IndexType,
    /// PLA 绱㈠紩瀹炰緥
    pla_index: Option<PiecewiseLinearIndex>,
    /// LIPP 绱㈠紩瀹炰緥
    lipp_index: Option<LippIndex>,
    /// 鏄惁宸茶缁?    trained: bool,
}

impl Default for SelfDesigningIndex {
    fn default() -> Self {
        Self {
            selected: IndexType::BinarySearch,
            pla_index: None,
            lipp_index: None,
            trained: false,
        }
    }
}

impl SelfDesigningIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// 鑷姩閫夋嫨骞惰缁冩渶浼樼储寮?    pub fn auto_train(&mut self, keys: &[f64], positions: &[u64]) {
        if keys.len() < 10 {
            self.selected = IndexType::BinarySearch;
            self.trained = true;
            return;
        }

        // 璇勪及鍊欓€夌储寮?        let mut results = Vec::new();

        // PLA
        let mut pla = PiecewiseLinearIndex::new(10);
        pla.train(keys, positions);
        let pla_error = Self::eval_pla_error(&pla, keys, positions);
        let pla_memory = pla.segment_count() * 32; // 浼扮畻
        results.push(IndexEvalResult {
            index_type: IndexType::Pla,
            avg_error: pla_error,
            memory_bytes: pla_memory,
            score: pla_error * 10.0 + pla_memory as f64 * 0.001,
        });

        // LIPP
        let mut lipp = LippIndex::new(10);
        lipp.train(keys, positions);
        let lipp_error = 1.0 - lipp.exact_hit_rate();
        let lipp_memory = keys.len() * 24; // 浼扮畻
        results.push(IndexEvalResult {
            index_type: IndexType::Lipp,
            avg_error: lipp_error,
            memory_bytes: lipp_memory,
            score: lipp_error * 10.0 + lipp_memory as f64 * 0.001,
        });

        // 绾挎€э紙浠呭杩戜技绾挎€ф暟鎹湁鏁堬級
        let linear_error = Self::eval_linear_error(keys, positions);
        results.push(IndexEvalResult {
            index_type: IndexType::Linear,
            avg_error: linear_error,
            memory_bytes: 16, // 鍙瓨 slope + intercept
            score: linear_error * 10.0 + 16.0 * 0.001,
        });

        // 浜屽垎鎼滅储锛堝熀鍑嗭級
        results.push(IndexEvalResult {
            index_type: IndexType::BinarySearch,
            avg_error: 0.0,
            memory_bytes: 0,
            score: 0.0 + keys.len() as f64 * 0.0001, // 鐢?log(n) 鎯╃綒
        });

        // 閫夋嫨寰楀垎鏈€浣庣殑锛堣宸?鍐呭瓨缁煎悎鏈€浼橈級
        results.sort_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let best = results[0].index_type;

        self.selected = best;
        match best {
            IndexType::Pla => self.pla_index = Some(pla),
            IndexType::Lipp => self.lipp_index = Some(lipp),
            _ => {}
        }
        self.trained = true;
    }

    /// 鑾峰彇閫夋嫨鐨勭储寮曠被鍨?    pub fn selected_type(&self) -> IndexType {
        self.selected
    }

    /// 鏌ヨ
    pub fn lookup(&mut self, key: f64) -> Option<usize> {
        match self.selected {
            IndexType::Pla => self.pla_index.as_ref().map(|pla| {
                let (pos, _) = pla.predict(key);
                pos as usize
            }),
            IndexType::Lipp => self.lipp_index.as_mut().map(|lipp| {
                let (pos, _) = lipp.lookup(key);
                pos as usize
            }),
            IndexType::Linear => {
                // 绠€鍗曠嚎鎬ч娴嬶紙鍋囪宸茶缁冿級
                None // 瀹為檯闇€瑕佸瓨 slope/intercept
            }
            IndexType::BinarySearch => None,
        }
    }

    fn eval_pla_error(pla: &PiecewiseLinearIndex, keys: &[f64], positions: &[u64]) -> f64 {
        let sample_size = 100.min(keys.len());
        let step = (keys.len() / sample_size).max(1);
        let mut total_error = 0.0f64;
        let mut count = 0;
        for i in (0..keys.len()).step_by(step) {
            let (pred, _) = pla.predict(keys[i]);
            let error = (pred as f64 - positions[i] as f64).abs();
            total_error += error;
            count += 1;
        }
        if count > 0 {
            total_error / count as f64
        } else {
            f64::MAX
        }
    }

    fn eval_linear_error(keys: &[f64], positions: &[u64]) -> f64 {
        if keys.len() < 2 {
            return f64::MAX;
        }
        // 鐢ㄩ灏句袱鐐规嫙鍚堢嚎鎬?        let slope = (positions[keys.len() - 1] as f64 - positions[0] as f64)
            / (keys[keys.len() - 1] - keys[0]).max(1e-10);
        let intercept = positions[0] as f64 - slope * keys[0];

        let sample_size = 100.min(keys.len());
        let step = (keys.len() / sample_size).max(1);
        let mut total_error = 0.0f64;
        let mut count = 0;
        for i in (0..keys.len()).step_by(step) {
            let pred = slope * keys[i] + intercept;
            let error = (pred - positions[i] as f64).abs();
            total_error += error;
            count += 1;
        }
        if count > 0 {
            total_error / count as f64
        } else {
            f64::MAX
        }
    }
}

// ========================================================================
// TinyInferenceModel 鈥?SRM 钂搁浼樺寲 (绾煩闃垫帹鐞?
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TinyInferenceModel {
    weights: Vec<Vec<f32>>,
    bias: Vec<f32>,
    input_dim: usize,
    output_dim: usize,
}

impl TinyInferenceModel {
    pub fn new(input_dim: usize, output_dim: usize) -> Self {
        let scale = (2.0 / (input_dim + output_dim) as f32).sqrt();
        let weights = (0..output_dim)
            .map(|_| (0..input_dim).map(|_| rand_factor() * scale).collect())
            .collect();
        Self {
            weights,
            bias: vec![0.0; output_dim],
            input_dim,
            output_dim,
        }
    }

    pub fn predict(&self, input: &[f32]) -> Vec<f32> {
        let mut scores = Vec::with_capacity(self.output_dim);
        for i in 0..self.output_dim {
            let mut sum = self.bias[i];
            for j in 0..self.input_dim {
                sum += self.weights[i][j] * input[j];
            }
            scores.push(sum);
        }
        let max_s = scores.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exps: Vec<f32> = scores.iter().map(|s| (s - max_s).exp()).collect();
        let sum: f32 = exps.iter().sum();
        exps.into_iter().map(|e| e / sum).collect()
    }

    pub fn train_one(&mut self, input: &[f32], target: usize, lr: f32) {
        let probs = self.predict(input);
        for i in 0..self.output_dim {
            let t = if i == target { 1.0 } else { 0.0 };
            let grad = probs[i] - t;
            for j in 0..self.input_dim {
                self.weights[i][j] -= lr * grad * input[j];
            }
            self.bias[i] -= lr * grad;
        }
    }

    pub fn predict_class(&self, input: &[f32]) -> usize {
        self.predict(input)
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
}

fn rand_factor() -> f32 {
    use std::cell::Cell;
    thread_local! { static SEED: Cell<u64> = Cell::new(12345); }
    SEED.with(|s| {
        let mut seed = s.get();
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        s.set(seed);
        ((seed >> 33) as f32) / (1u64 << 31) as f32 - 1.0
    })
}

// ========================================================================
// WALDEN 鈥?宸ヤ綔璐熻浇鎰熺煡瀛︿範鏍戠储寮?(2026)
//
// 璁烘枃: WALDEN: Workload-Aware Learned Tree Index
// 鍗囩骇 LIPP锛氱儹鐐?key 鏉冮噸楂?鈫?鏀炬祬灞傦紝鍐?key 鈫?鏀炬繁灞?// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaldenIndex {
    /// PLA 鍩虹绱㈠紩
    pla: PiecewiseLinearIndex,
    /// 绮剧‘鏄犲皠锛堝姞鏉冪増锛?    exact_map: HashMap<u64, (u64, f32)>, // key_bits 鈫?(position, weight)
    /// 璁块棶棰戠巼缁熻
    access_count: HashMap<u64, u32>,
    /// 鎬绘煡璇㈡鏁?    total_lookups: u64,
    /// 閲嶆帓搴忓悗鐨?keys锛堟寜鏉冮噸鎺掑簭锛?    weighted_keys: Vec<(f64, u64, f32)>, // (key, position, weight)
    /// 鏄惁宸叉寜鏉冮噸閲嶆帓搴?    reordered: bool,
}

impl WaldenIndex {
    pub fn new(max_error: i64) -> Self {
        Self {
            pla: PiecewiseLinearIndex::new(max_error),
            exact_map: HashMap::new(),
            access_count: HashMap::new(),
            total_lookups: 0,
            weighted_keys: Vec::new(),
            reordered: false,
        }
    }

    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        self.pla.train(keys, positions);
        for i in 0..keys.len() {
            let (pred, err) = self.pla.predict(keys[i]);
            if err == 0 && pred == positions[i] {
                self.exact_map
                    .insert(keys[i].to_bits(), (positions[i], 1.0));
            }
            self.weighted_keys.push((keys[i], positions[i], 1.0));
        }
    }

    /// 鏌ヨ锛堣嚜鍔ㄨ褰曡闂鐜囷級
    pub fn lookup(&mut self, key: f64) -> (u64, bool) {
        self.total_lookups += 1;
        let key_bits = key.to_bits();
        *self.access_count.entry(key_bits).or_insert(0) += 1;

        // 绮剧‘鏄犲皠璺緞
        if let Some(&(_, weight)) = self.exact_map.get(&key_bits) {
            if weight > 0.5 {
                // 鐑偣 key 鐩存帴杩斿洖锛屾棤 last-mile
                return (self.exact_map.get(&key_bits).unwrap().0, false);
            }
        }

        let (pos, _) = self.pla.predict(key);
        (pos, true)
    }

    /// 鏍规嵁璁块棶棰戠巼閲嶆帓搴忥紙鐑偣 key 鏀炬祬灞傦級
    ///
    /// 灏嗚闂鐜囬珮鐨?key 鐨勬潈閲嶆彁鍗囷紝浣垮叾鍦ㄧ储寮曚腑鐨勬煡鎵捐矾寰勬洿鐭?    pub fn reorder_by_workload(&mut self) {
        if self.access_count.is_empty() {
            return;
        }

        let max_count = self.access_count.values().max().copied().unwrap_or(1);

        // 鏇存柊鏉冮噸锛氳闂鐜囪秺楂樻潈閲嶈秺澶?        for entry in &mut self.weighted_keys {
            let key_bits = entry.0.to_bits();
            let count = self.access_count.get(&key_bits).copied().unwrap_or(0);
            entry.2 = 1.0 + (count as f32 / max_count as f32) * 9.0; // 鏉冮噸 1.0 ~ 10.0
        }

        // 鎸夋潈閲嶉檷搴忔帓搴忥紙鐑偣 key 浼樺厛锛?        self.weighted_keys
            .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

        // 鏇存柊绮剧‘鏄犲皠涓殑鏉冮噸
        for (key, _, weight) in &self.weighted_keys {
            if let Some(entry) = self.exact_map.get_mut(&key.to_bits()) {
                entry.1 = *weight;
            }
        }

        self.reordered = true;
    }

    /// 鑾峰彇鐑偣 key 鏁伴噺锛堣闂鏁?> 骞冲潎鍊肩殑 key锛?    pub fn hot_key_count(&self) -> usize {
        if self.access_count.is_empty() {
            return 0;
        }
        let avg = self.total_lookups as f32 / self.access_count.len() as f32;
        self.access_count
            .values()
            .filter(|&&c| c as f32 > avg)
            .count()
    }

    pub fn total_lookups(&self) -> u64 {
        self.total_lookups
    }
    pub fn is_reordered(&self) -> bool {
        self.reordered
    }
}
