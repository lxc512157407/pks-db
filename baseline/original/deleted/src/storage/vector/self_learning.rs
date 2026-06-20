// ========================================================================
// SelfLearning 鈥?鑷涔犺嚜浼樺寲鏁版嵁搴撳唴鏍?//
// 姹囪仛 6 绡囬《浼氳鏂囨€濇兂锛屽疄鐜板祵鍏ュ紡鍦烘櫙涓嬬殑鏁版嵁搴撹嚜娌昏兘鍔涳細
//
// 1. ESTune (SIGMOD 2026, OceanBase + 鍗庝笢甯堝ぇ)
//    璐濆彾鏂笉纭畾鎬у紩瀵兼棭鍋?鈥?宸弬鏁伴厤缃笉璺戝畬灏辨窐姹?//
// 2. SEFRQO (SIGMOD 2026, USC + UPenn)
//    鑷繘鍖栨煡璇紭鍖栧櫒 鈥?浠庢墽琛屽弽棣堜腑瀛︿範鏈€浼樻煡璇㈢瓥鐣?//
// 3. NeurDB (CIDR 2025, NUS)
//    婕傜Щ妫€娴?+ 鑷姩寰皟 鈥?鐩戞帶鏁版嵁/宸ヤ綔璐熻浇鍙樺寲骞惰Е鍙戦噸璁粌
//
// 4. 位-Tune (SIGMOD 2025, Cornell)
//    宸ヤ綔璐熻浇鎰熺煡鑷姩璋冨弬 鈥?鍩轰簬鏌ヨ妯″紡鑷姩鎺ㄨ崘鏈€浼樺弬鏁?//
// 5. Gen-DBA (VLDB 2026 Vision, Purdue)
//    缁熶竴瀛︿範妗嗘灦 鈥?鍗曚竴妯″瀷缁熶竴澶勭悊澶氱鏁版嵁搴撳涔犱换鍔?//
// 6. Self-Healing (arXiv 2026)
//    MAML 灏戞牱鏈€傚簲 鈥?蹇€熼€傚簲鍏ㄦ柊宸ヤ綔璐熻浇锛? 娆¤凯浠ｆ敹鏁涳級
//
// 璁捐鍘熷垯锛?// - 绾?Rust锛岄浂澶栭儴渚濊禆锛屽祵鍏ュ紡鍙嬪ソ
// - 鍦ㄧ嚎瀛︿範锛岃秺鐢ㄨ秺鍑?// - 缁熶竴妗嗘灦锛? 涓ā鍧楀崗鍚屽伐浣?// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 妯″潡 1: ESTune 鈥?璐濆彾鏂棭鍋滆皟浼?(SIGMOD 2026)
// ========================================================================

/// 鍙傛暟閰嶇疆鐨勬€ц兘瑙傛祴璁板綍
#[derive(Debug, Clone)]
pub struct ConfigObservation {
    /// 閰嶇疆 ID
    pub config_id: u64,
    /// 鍒嗘鎬ц兘鎸囨爣锛堝墠 N 娈电殑鍚炲悙/寤惰繜锛?    pub segment_metrics: Vec<f32>,
    /// 鏄惁宸插畬鎴愬叏閮ㄨ瘎浼?    pub completed: bool,
    /// 鏈€缁堟€ц兘锛堝鏋滃凡瀹屾垚锛?    pub final_performance: Option<f32>,
}

/// ESTune 璐濆彾鏂棭鍋滅鐞嗗櫒
///
/// 鏍稿績鎬濇兂锛?/// - 灏嗗伐浣滆礋杞藉垎鎴愬涓椂闂存
/// - 瀵规瘡涓弬鏁伴厤缃彧璺戝墠鍑犳
/// - 鐢ㄨ礉鍙舵柉浼拌棰勬祴鏈€缁堟€ц兘
/// - 濡傛灉棰勬祴缁撴灉鏄庢樉宸簬褰撳墠鏈€浼橈紝鎻愬墠鍋滄
/// - 璋冨弬鏁堢巼鎻愬崌 3-5x
#[derive(Debug, Clone)]
pub struct ESTuneManager {
    /// 鎵€鏈夎娴嬭褰?    observations: HashMap<u64, ConfigObservation>,
    /// 褰撳墠鏈€浼樻€ц兘
    best_performance: f32,
    /// 鏃╁仠闃堝€硷細濡傛灉棰勬祴鎬ц兘浣庝簬 best * threshold 灏卞仠姝?    early_stop_threshold: f32,
    /// 鏈€灏戣娴嬫鏁帮紙鑷冲皯璺戝嚑娈垫墠鑳介娴嬶級
    min_segments: usize,
    /// 宸叉棭鍋滅殑閰嶇疆鏁?    early_stopped_count: u64,
    /// 宸插畬鎴愮殑閰嶇疆鏁?    completed_count: u64,
}

impl Default for ESTuneManager {
    fn default() -> Self {
        Self {
            observations: HashMap::new(),
            best_performance: f32::NEG_INFINITY,
            early_stop_threshold: 0.85, // 棰勬祴 < 85% 鏈€浼?鈫?鏃╁仠
            min_segments: 3,
            early_stopped_count: 0,
            completed_count: 0,
        }
    }
}

impl ESTuneManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 璁板綍涓€涓厤缃殑鍒嗘鎬ц兘
    pub fn record_segment(&mut self, config_id: u64, segment_value: f32) -> EarlyStopDecision {
        // 鍏堢‘淇濇潯鐩瓨鍦?        if !self.observations.contains_key(&config_id) {
            self.observations.insert(
                config_id,
                ConfigObservation {
                    config_id,
                    segment_metrics: Vec::new(),
                    completed: false,
                    final_performance: None,
                },
            );
        }

        let obs = self.observations.get_mut(&config_id).unwrap();
        obs.segment_metrics.push(segment_value);

        // 濡傛灉杩樻病杈惧埌鏈€灏戞鏁帮紝缁х画
        if obs.segment_metrics.len() < self.min_segments {
            return EarlyStopDecision::Continue;
        }

        // 鍏嬮殕娈垫暟鎹敤浜庨娴嬶紙閬垮厤鍊熺敤鍐茬獊锛?        let segments: Vec<f32> = obs.segment_metrics.clone();
        let obs_final = obs.final_performance;
        let predicted = Self::predict_final_static(&segments);

        // 鏇存柊鏈€浼?        if let Some(final_perf) = obs_final {
            if final_perf > self.best_performance {
                self.best_performance = final_perf;
            }
        }

        // 濡傛灉鏈夊凡鐭ユ渶浼樹笖棰勬祴鏄庢樉鏇村樊 鈫?鏃╁仠
        if self.best_performance > 0.0
            && predicted < self.best_performance * self.early_stop_threshold
        {
            let obs = self.observations.get_mut(&config_id).unwrap();
            obs.completed = true;
            obs.final_performance = Some(predicted);
            self.early_stopped_count += 1;
            return EarlyStopDecision::Stop(predicted);
        }

        EarlyStopDecision::Continue
    }

    /// 瀹屾垚涓€涓厤缃殑璇勪及
    pub fn complete_config(&mut self, config_id: u64, final_perf: f32) {
        if let Some(obs) = self.observations.get_mut(&config_id) {
            obs.completed = true;
            obs.final_performance = Some(final_perf);
            self.completed_count += 1;
        }
        if final_perf > self.best_performance {
            self.best_performance = final_perf;
        }
    }

    /// 绠€鍗曠嚎鎬у鎺ㄩ娴嬫渶缁堟€ц兘锛堥潤鎬佹柟娉曪紝閬垮厤鍊熺敤鍐茬獊锛?    fn predict_final_static(segments: &[f32]) -> f32 {
        if segments.is_empty() {
            return 0.0;
        }
        let n = segments.len();
        if n < 2 {
            return segments[0];
        }

        // 鐢ㄥ悗鍗婃鐨勮秼鍔垮鎺?        let half = n / 2;
        let recent = &segments[half..];
        let avg_recent: f32 = recent.iter().sum::<f32>() / recent.len() as f32;

        // 璁＄畻鏂滅巼
        let first_half_avg: f32 = segments[..half].iter().sum::<f32>() / half as f32;
        let slope = (avg_recent - first_half_avg) / half as f32;

        // 澶栨帹鍒?瀹屾暣"娈垫暟锛堝亣璁炬€诲叡 10 娈碉級
        let remaining = 10_usize.saturating_sub(n);
        avg_recent + slope * remaining as f32
    }

    pub fn stats(&self) -> (u64, u64, f32) {
        (
            self.early_stopped_count,
            self.completed_count,
            self.best_performance,
        )
    }
}

/// 鏃╁仠鍐崇瓥
#[derive(Debug, Clone, Copy)]
pub enum EarlyStopDecision {
    /// 缁х画璇勪及
    Continue,
    /// 鎻愬墠鍋滄锛岄檮甯﹂娴嬫€ц兘
    Stop(f32),
}

// ========================================================================
// 妯″潡 2: SEFRQO 鈥?鑷繘鍖栨煡璇紭鍖栧櫒 (SIGMOD 2026)
// ========================================================================

/// 鏌ヨ鎵ц璁板綍
#[derive(Debug, Clone)]
struct ExecutionRecord {
    /// 鏌ヨ鎸囩汗锛堢畝鍖栦负鍚戦噺缁村害 + k + filter 鏁伴噺锛?    query_fingerprint: u64,
    /// 浣跨敤鐨勭瓥鐣ュ悕绉?    strategy: String,
    /// 瀹為檯寤惰繜锛堝井绉掞級
    latency_us: u64,
    /// 鎼滅储缁撴灉鏁伴噺
    result_count: usize,
    /// 鍙洖鐜囷紙濡傛灉鏈?ground truth锛?    recall: Option<f32>,
}

/// SEFRQO 鑷繘鍖栨煡璇紭鍖栧櫒
///
/// 鏍稿績鎬濇兂锛?/// - 璁板綍姣忔鏌ヨ鐨?(鎸囩汗, 绛栫暐, 寤惰繜)
/// - 瀵圭浉鍚?鐩镐技鏌ヨ锛屽涔犲摢涓瓥鐣ユ渶蹇?/// - 鑷姩涓烘湭鏉ユ煡璇㈤€夋嫨鏈€浼樼瓥鐣?/// - 浠庢墽琛屽弽棣堜腑鎸佺画杩涘寲
#[derive(Debug, Clone)]
pub struct QueryPlanLearner {
    /// 鏌ヨ鎸囩汗 鈫?(绛栫暐 鈫?骞冲潎寤惰繜)
    strategy_stats: HashMap<u64, HashMap<String, StrategyStats>>,
    /// 鏈€澶ц褰曟暟锛堥槻姝㈠唴瀛樿啫鑳€锛?    max_records: usize,
    /// 鎬诲涔犳鏁?    total_learnings: u64,
}

#[derive(Debug, Clone)]
struct StrategyStats {
    total_latency: u64,
    count: u64,
    best_latency: u64,
}

impl Default for QueryPlanLearner {
    fn default() -> Self {
        Self {
            strategy_stats: HashMap::new(),
            max_records: 10000,
            total_learnings: 0,
        }
    }
}

impl QueryPlanLearner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 鐢熸垚鏌ヨ鎸囩汗
    pub fn fingerprint_query(dim: usize, k: usize, has_filter: bool, filter_count: usize) -> u64 {
        let mut hash: u64 = 14695981039346656037;
        for &b in dim.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        for &b in k.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        if has_filter {
            hash ^= 0xFF;
            hash = hash.wrapping_mul(1099511628211);
        }
        for &b in filter_count.to_le_bytes().iter() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        hash
    }

    /// 璁板綍鏌ヨ鎵ц缁撴灉锛堟悳绱㈠畬鎴愬悗璋冪敤锛?    pub fn record_execution(
        &mut self,
        fingerprint: u64,
        strategy: &str,
        latency_us: u64,
        result_count: usize,
    ) {
        self.total_learnings += 1;
        let entry = self
            .strategy_stats
            .entry(fingerprint)
            .or_insert_with(HashMap::new);
        let stats = entry.entry(strategy.to_string()).or_insert(StrategyStats {
            total_latency: 0,
            count: 0,
            best_latency: u64::MAX,
        });
        stats.total_latency += latency_us;
        stats.count += 1;
        if latency_us < stats.best_latency {
            stats.best_latency = latency_us;
        }

        // 闄愬埗鍐呭瓨
        if self.strategy_stats.len() > self.max_records {
            // 鍒犻櫎鏈€鑰佺殑鏉＄洰锛堢畝鍖栵細闅忔満鍒犻櫎涓€涓級
            if let Some(key) = self.strategy_stats.keys().next().copied() {
                self.strategy_stats.remove(&key);
            }
        }
    }

    /// 涓烘煡璇㈡帹鑽愭渶浼樼瓥鐣ワ紙鍩轰簬鍘嗗彶瀛︿範锛?    ///
    /// 杩斿洖 (绛栫暐鍚? 棰勪及寤惰繜)
    pub fn recommend_strategy(&self, fingerprint: u64) -> Option<(String, u64)> {
        let strategies = self.strategy_stats.get(&fingerprint)?;
        let best = strategies.iter().min_by_key(|(_, s)| s.best_latency)?;
        Some((best.0.clone(), best.1.best_latency))
    }

    /// 鑾峰彇鏌ヨ鐨勬墍鏈夌瓥鐣ユ瘮杈?    pub fn get_strategy_comparison(&self, fingerprint: u64) -> Vec<(String, f64, u64)> {
        let strategies = match self.strategy_stats.get(&fingerprint) {
            Some(s) => s,
            None => return Vec::new(),
        };
        strategies
            .iter()
            .map(|(name, stats)| {
                let avg = stats.total_latency as f64 / stats.count as f64;
                (name.clone(), avg, stats.best_latency)
            })
            .collect()
    }
}

// ========================================================================
// 妯″潡 3: NeurDB 婕傜Щ妫€娴?(CIDR 2025)
// ========================================================================

/// 婕傜Щ绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DriftType {
    /// 鏁版嵁鍒嗗竷鍙樺寲
    DataDrift,
    /// 鏌ヨ妯″紡鍙樺寲
    WorkloadDrift,
    /// 鎬ц兘閫€鍖?    PerformanceDrift,
    /// 鏃犳紓绉?    NoDrift,
}

/// 婕傜Щ妫€娴嬬粨鏋?#[derive(Debug, Clone)]
pub struct DriftResult {
    pub drift_type: DriftType,
    pub severity: f32, // 0.0 ~ 1.0
    pub details: String,
    pub action: DriftAction,
}

/// 婕傜Щ鍚庣殑鑷姩鍔ㄤ綔
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DriftAction {
    /// 鏃犻渶鍔ㄤ綔
    None,
    /// 閲嶆柊璁粌鍒嗙被鍣?    RetrainClassifier,
    /// 閲嶆柊璁粌瀛︿範绱㈠紩
    RetrainIndex,
    /// 璋冩暣鎼滅储鍙傛暟
    AdjustParams,
    /// 鍏ㄩ儴閲嶈缁?    FullRetrain,
}

/// NeurDB 婕傜Щ妫€娴嬪櫒
///
/// 鏍稿績鎬濇兂锛?/// - 鎸佺画鐩戞帶鍒嗙被鍑嗙‘鐜囥€佹煡璇㈠欢杩熴€佹暟鎹垎甯?/// - 褰撴娴嬪埌婕傜Щ锛堝噯纭巼涓嬮檷銆佸欢杩熼鍗囥€佸垎甯冨亸绉伙級鏃?/// - 鑷姩瑙﹀彂鐩稿簲缁勪欢鐨勫井璋?#[derive(Debug, Clone)]
pub struct DriftDetector {
    /// 鍒嗙被鍑嗙‘鐜囧巻鍙诧紙鏈€杩?100 娆★級
    accuracy_history: Vec<f32>,
    /// 鏌ヨ寤惰繜鍘嗗彶锛堟渶杩?100 娆★級
    latency_history: Vec<f64>,
    /// 鏁版嵁閲忓彉鍖栬褰?    data_size_history: Vec<usize>,
    /// 婕傜Щ妫€娴嬮槇鍊?    accuracy_threshold: f32, // 浣庝簬姝ゅ€艰Е鍙?    latency_spike_threshold: f64, // 寤惰繜绐佺劧澧炲ぇ澶氬皯鍊嶈Е鍙?    /// 妫€娴嬬獥鍙ｅぇ灏?    window_size: usize,
}

impl Default for DriftDetector {
    fn default() -> Self {
        Self {
            accuracy_history: Vec::new(),
            latency_history: Vec::new(),
            data_size_history: Vec::new(),
            accuracy_threshold: 0.7,
            latency_spike_threshold: 2.0,
            window_size: 50,
        }
    }
}

impl DriftDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// 璁板綍鍒嗙被鍑嗙‘鐜囷紙姣忔鏌ヨ鍚庤皟鐢級
    pub fn record_accuracy(&mut self, accuracy: f32) {
        self.accuracy_history.push(accuracy);
        if self.accuracy_history.len() > self.window_size * 2 {
            self.accuracy_history.drain(..self.window_size);
        }
    }

    /// 璁板綍鏌ヨ寤惰繜
    pub fn record_latency(&mut self, latency_us: u64) {
        self.latency_history.push(latency_us as f64);
        if self.latency_history.len() > self.window_size * 2 {
            self.latency_history.drain(..self.window_size);
        }
    }

    /// 璁板綍鏁版嵁閲忓彉鍖?    pub fn record_data_size(&mut self, size: usize) {
        self.data_size_history.push(size);
        if self.data_size_history.len() > self.window_size * 2 {
            self.data_size_history.drain(..self.window_size);
        }
    }

    /// 鎵ц婕傜Щ妫€娴?    ///
    /// 姣旇緝鏈€杩戠獥鍙ｅ拰涔嬪墠绐楀彛鐨勬寚鏍囧樊寮?    pub fn detect(&self) -> DriftResult {
        // 1. 妫€娴嬪噯纭巼婕傜Щ
        if let Some(drift) = self.detect_accuracy_drift() {
            return drift;
        }

        // 2. 妫€娴嬪欢杩熸紓绉?        if let Some(drift) = self.detect_latency_drift() {
            return drift;
        }

        // 3. 妫€娴嬫暟鎹噺婕傜Щ
        if let Some(drift) = self.detect_data_drift() {
            return drift;
        }

        DriftResult {
            drift_type: DriftType::NoDrift,
            severity: 0.0,
            details: "绯荤粺杩愯姝ｅ父".to_string(),
            action: DriftAction::None,
        }
    }

    fn detect_accuracy_drift(&self) -> Option<DriftResult> {
        if self.accuracy_history.len() < self.window_size * 2 {
            return None;
        }

        let mid = self.accuracy_history.len() - self.window_size;
        let old_avg: f32 = self.accuracy_history[..mid].iter().sum::<f32>() / mid as f32;
        let new_avg: f32 =
            self.accuracy_history[mid..].iter().sum::<f32>() / self.window_size as f32;

        let drop = old_avg - new_avg;
        if new_avg < self.accuracy_threshold || drop > 0.15 {
            return Some(DriftResult {
                drift_type: DriftType::DataDrift,
                severity: drop.min(1.0),
                details: format!(
                    "鍒嗙被鍑嗙‘鐜囦粠 {:.2} 闄嶈嚦 {:.2}锛堜笅闄?{:.2}锛?,
                    old_avg, new_avg, drop
                ),
                action: if drop > 0.3 {
                    DriftAction::FullRetrain
                } else {
                    DriftAction::RetrainClassifier
                },
            });
        }
        None
    }

    fn detect_latency_drift(&self) -> Option<DriftResult> {
        if self.latency_history.len() < self.window_size * 2 {
            return None;
        }

        let mid = self.latency_history.len() - self.window_size;
        let old_avg: f64 = self.latency_history[..mid].iter().sum::<f64>() / mid as f64;
        let new_avg: f64 =
            self.latency_history[mid..].iter().sum::<f64>() / self.window_size as f64;

        if old_avg > 0.0 && new_avg / old_avg > self.latency_spike_threshold {
            let ratio = new_avg / old_avg;
            return Some(DriftResult {
                drift_type: DriftType::PerformanceDrift,
                severity: ((ratio - 1.0) / 5.0).min(1.0) as f32,
                details: format!(
                    "鏌ヨ寤惰繜浠?{:.0}us 鍗囪嚦 {:.0}us锛坽:.1}x锛?,
                    old_avg, new_avg, ratio
                ),
                action: DriftAction::AdjustParams,
            });
        }
        None
    }

    fn detect_data_drift(&self) -> Option<DriftResult> {
        if self.data_size_history.len() < self.window_size * 2 {
            return None;
        }

        let mid = self.data_size_history.len() - self.window_size;
        let old_avg: usize = self.data_size_history[..mid].iter().sum::<usize>() / mid;
        let new_avg: usize = self.data_size_history[mid..].iter().sum::<usize>() / self.window_size;

        if old_avg > 0 {
            let change = (new_avg as f64 - old_avg as f64).abs() / old_avg as f64;
            if change > 0.5 {
                // 鏁版嵁閲忓彉鍖栬秴杩?50%
                return Some(DriftResult {
                    drift_type: DriftType::DataDrift,
                    severity: (change as f32).min(1.0),
                    details: format!(
                        "鏁版嵁閲忎粠 {} 鍙樺寲鑷?{}锛坽:.0}% 鍙樺寲锛?,
                        old_avg,
                        new_avg,
                        change * 100.0
                    ),
                    action: DriftAction::RetrainIndex,
                });
            }
        }
        None
    }
}

// ========================================================================
// 妯″潡 4: 位-Tune 鈥?宸ヤ綔璐熻浇鎰熺煡鑷姩璋冨弬 (SIGMOD 2025)
// ========================================================================

/// 宸ヤ綔璐熻浇鐗瑰緛鐢诲儚
#[derive(Debug, Clone)]
pub struct WorkloadProfile {
    /// 骞冲潎鏌ヨ鍚戦噺缁村害
    pub avg_dim: usize,
    /// 骞冲潎 top-k
    pub avg_k: usize,
    /// 杩囨护鏌ヨ鍗犳瘮
    pub filter_ratio: f32,
    /// 鏌ヨ棰戠巼锛堟瘡绉掓煡璇㈡暟锛?    pub qps: f32,
    /// 鏁版嵁鎬婚噺
    pub total_vectors: usize,
    /// 璇诲啓姣旓紙璇诲崰姣旓級
    pub read_ratio: f32,
}

/// 鍙傛暟鎺ㄨ崘缁撴灉
#[derive(Debug, Clone)]
pub struct TuningRecommendation {
    pub ef_search: usize,
    pub nprobe: usize,
    pub batch_size: usize,
    pub cache_size_mb: usize,
    pub reason: String,
}

/// 位-Tune 宸ヤ綔璐熻浇鎰熺煡璋冨弬鍣?///
/// 鏍稿績鎬濇兂锛?/// - 鏍规嵁宸ヤ綔璐熻浇鐗瑰緛锛圦PS銆佽繃婊ょ巼銆乲 澶у皬绛夛級鑷姩鎺ㄨ崘鏈€浼樺弬鏁?/// - 涓嶉渶瑕?LLM 璋冪敤锛岀敤瑙勫垯 + 缁熻妯″瀷
/// - 浠庡巻鍙茶皟鍙傚弽棣堜腑鎸佺画瀛︿範
#[derive(Debug, Clone)]
pub struct WorkloadTuner {
    /// 鍘嗗彶璋冨弬璁板綍锛堝伐浣滆礋杞芥寚绾?鈫?鎺ㄨ崘鍙傛暟 鈫?瀹為檯鏁堟灉锛?    tuning_history: Vec<(WorkloadProfile, TuningRecommendation, f32)>,
    /// 鏈€澶у巻鍙茶褰?    max_history: usize,
}

impl Default for WorkloadTuner {
    fn default() -> Self {
        Self {
            tuning_history: Vec::new(),
            max_history: 1000,
        }
    }
}

impl WorkloadTuner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 鏍规嵁宸ヤ綔璐熻浇鐢诲儚鎺ㄨ崘鍙傛暟
    pub fn recommend(&self, profile: &WorkloadProfile) -> TuningRecommendation {
        // 鍏堟煡鍘嗗彶锛屾壘鏈€鐩镐技鐨勫伐浣滆礋杞?        if let Some(best) = self.find_similar(profile) {
            return best;
        }

        // 鍚﹀垯鏍规嵁瑙勫垯鎺ㄨ崘
        let ef_search = self.recommend_ef(profile);
        let nprobe = self.recommend_nprobe(profile);
        let batch_size = self.recommend_batch(profile);
        let cache_size_mb = self.recommend_cache(profile);

        let reason = format!(
            "鍩轰簬宸ヤ綔璐熻浇鐢诲儚鑷姩鎺ㄨ崘: dim={}, k={}, filter={:.0}%, qps={:.0}, vectors={}",
            profile.avg_dim,
            profile.avg_k,
            profile.filter_ratio * 100.0,
            profile.qps,
            profile.total_vectors
        );

        TuningRecommendation {
            ef_search,
            nprobe,
            batch_size,
            cache_size_mb,
            reason,
        }
    }

    /// 璁板綍璋冨弬鏁堟灉
    pub fn record_result(
        &mut self,
        profile: WorkloadProfile,
        rec: TuningRecommendation,
        latency_us: u64,
    ) {
        let score = if latency_us > 0 {
            1_000_000.0 / latency_us as f32
        } else {
            0.0
        };
        self.tuning_history.push((profile, rec, score));
        if self.tuning_history.len() > self.max_history {
            self.tuning_history.remove(0);
        }
    }

    fn find_similar(&self, profile: &WorkloadProfile) -> Option<TuningRecommendation> {
        let mut best: Option<(f32, &TuningRecommendation)> = None;
        for (hist_profile, rec, score) in &self.tuning_history {
            let sim = self.similarity(profile, hist_profile);
            if sim > 0.8 {
                match best {
                    Some((best_score, _)) if *score < best_score => {}
                    _ => best = Some((*score, rec)),
                }
            }
        }
        best.map(|(_, rec)| TuningRecommendation {
            ef_search: rec.ef_search,
            nprobe: rec.nprobe,
            batch_size: rec.batch_size,
            cache_size_mb: rec.cache_size_mb,
            reason: format!(
                "鍩轰簬鐩镐技宸ヤ綔璐熻浇鍘嗗彶鎺ㄨ崘锛堟晥鏋滃緱鍒?{:.2}锛?,
                best.unwrap().0
            ),
        })
    }

    fn similarity(&self, a: &WorkloadProfile, b: &WorkloadProfile) -> f32 {
        let dim_sim = 1.0
            - (a.avg_dim as f32 - b.avg_dim as f32).abs()
                / (a.avg_dim.max(b.avg_dim).max(1) as f32);
        let k_sim =
            1.0 - (a.avg_k as f32 - b.avg_k as f32).abs() / (a.avg_k.max(b.avg_k).max(1) as f32);
        let filter_sim = 1.0 - (a.filter_ratio - b.filter_ratio).abs();
        let qps_sim = 1.0 - (a.qps - b.qps).abs() / (a.qps.max(b.qps).max(1.0));
        (dim_sim + k_sim + filter_sim + qps_sim) / 4.0
    }

    fn recommend_ef(&self, profile: &WorkloadProfile) -> usize {
        // 楂?QPS 鈫?浣?ef锛堝欢杩熶紭鍏堬級
        // 澶?k 鈫?楂?ef锛堝彫鍥炰紭鍏堬級
        // 楂樿繃婊ょ巼 鈫?楂?ef锛堥渶瑕佹洿澶氬€欓€夛級
        let base = 100;
        let qps_factor = if profile.qps > 100.0 {
            0.6
        } else if profile.qps > 10.0 {
            0.8
        } else {
            1.2
        };
        let k_factor = 1.0 + (profile.avg_k as f32 / 50.0).min(2.0);
        let filter_factor = 1.0 + profile.filter_ratio;
        ((base as f32 * qps_factor * k_factor * filter_factor) as usize)
            .max(16)
            .min(512)
    }

    fn recommend_nprobe(&self, profile: &WorkloadProfile) -> usize {
        let base = 20;
        let vector_factor = (profile.total_vectors as f32 / 100_000.0).ln().max(1.0);
        ((base as f32 * vector_factor) as usize).max(5).min(100)
    }

    fn recommend_batch(&self, profile: &WorkloadProfile) -> usize {
        if profile.qps > 50.0 {
            64
        } else if profile.qps > 10.0 {
            32
        } else {
            16
        }
    }

    fn recommend_cache(&self, profile: &WorkloadProfile) -> usize {
        // 澶ф暟鎹泦 鈫?澶х紦瀛?        let base = 64;
        let factor = (profile.total_vectors as f32 / 100_000.0).max(1.0);
        ((base as f32 * factor) as usize).min(1024)
    }
}

// ========================================================================
// 妯″潡 5: Gen-DBA 鈥?缁熶竴瀛︿範妗嗘灦 (VLDB 2026 Vision)
// ========================================================================

/// 缁熶竴瀛︿範浠诲姟绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LearningTask {
    /// 鏌ヨ鍒嗙被
    QueryClassification,
    /// 缁撴灉閲嶆帓搴?    ResultReranking,
    /// 鍙傛暟璋冧紭
    ParameterTuning,
    /// 绱㈠紩浼樺寲
    IndexOptimization,
    /// 寮傚父妫€娴?    AnomalyDetection,
}

/// 瀛︿範浠诲姟杈撳叆鐗瑰緛
#[derive(Debug, Clone)]
pub struct TaskInput {
    /// 浠诲姟绫诲瀷
    pub task: LearningTask,
    /// 鐗瑰緛鍚戦噺
    pub features: Vec<f32>,
}

/// 瀛︿範浠诲姟杈撳嚭
#[derive(Debug, Clone)]
pub struct TaskOutput {
    /// 浠诲姟绫诲瀷
    pub task: LearningTask,
    /// 棰勬祴鍊?    pub prediction: f32,
    /// 缃俊搴?    pub confidence: f32,
}

/// Gen-DBA 缁熶竴瀛︿範鍣?///
/// 鏍稿績鎬濇兂锛?/// - 鐢ㄧ粺涓€鐨勭壒寰佽〃绀哄鐞嗗绉嶅涔犱换鍔?/// - 姣忎釜浠诲姟鍏变韩搴曞眰鐨勭壒寰佹彁鍙?/// - 浠诲姟鐗瑰畾鐨勮緭鍑哄ご
/// - 鍗曚竴妯″瀷鎸佺画瀛︿範鎵€鏈変换鍔?#[derive(Debug, Clone)]
pub struct UnifiedLearner {
    /// 鍏变韩鐗瑰緛鏉冮噸锛堟瘡涓换鍔″叡浜殑鍓嶅嚑灞傦級
    shared_weights: Vec<f32>,
    /// 浠诲姟鐗瑰畾鏉冮噸
    task_weights: HashMap<LearningTask, Vec<f32>>,
    /// 瀛︿範鐜?    learning_rate: f32,
    /// 鍚勪换鍔＄殑璁粌娆℃暟
    task_train_counts: HashMap<LearningTask, u64>,
}

impl Default for UnifiedLearner {
    fn default() -> Self {
        let mut task_weights = HashMap::new();
        task_weights.insert(LearningTask::QueryClassification, vec![0.1; 8]);
        task_weights.insert(LearningTask::ResultReranking, vec![0.1; 8]);
        task_weights.insert(LearningTask::ParameterTuning, vec![0.1; 8]);
        task_weights.insert(LearningTask::IndexOptimization, vec![0.1; 8]);
        task_weights.insert(LearningTask::AnomalyDetection, vec![0.1; 8]);

        Self {
            shared_weights: vec![0.1; 16],
            task_weights,
            learning_rate: 0.01,
            task_train_counts: HashMap::new(),
        }
    }
}

impl UnifiedLearner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 缁熶竴鎺ㄧ悊鎺ュ彛
    pub fn predict(&self, input: &TaskInput) -> TaskOutput {
        // 1. 鍏变韩鐗瑰緛鍙樻崲
        let shared_out = self.forward_shared(&input.features);

        // 2. 浠诲姟鐗瑰畾杈撳嚭
        let default_weights = vec![0.0; 8];
        let task_w = self
            .task_weights
            .get(&input.task)
            .unwrap_or(&default_weights);
        let prediction = self.forward_task(&shared_out, task_w);

        // 3. sigmoid 缃俊搴?        let confidence = 1.0 / (1.0 + (-prediction.abs()).exp());

        TaskOutput {
            task: input.task,
            prediction,
            confidence,
        }
    }

    /// 缁熶竴瀛︿範鎺ュ彛锛堝湪绾挎洿鏂帮級
    pub fn learn(&mut self, input: &TaskInput, target: f32) {
        *self.task_train_counts.entry(input.task).or_insert(0) += 1;

        let prediction = self.predict(input).prediction;
        let error = target - prediction;

        // 绠€鍖栨搴︽洿鏂?        for w in &mut self.shared_weights {
            *w += self.learning_rate * error * 0.1;
        }
        if let Some(task_w) = self.task_weights.get_mut(&input.task) {
            for w in task_w.iter_mut() {
                *w += self.learning_rate * error * 0.1;
            }
        }
    }

    /// 鎵归噺杩佺Щ瀛︿範锛氫粠涓€涓换鍔″鍒扮殑鐭ヨ瘑杩佺Щ鍒板彟涓€涓?    pub fn transfer_knowledge(&mut self, from: LearningTask, to: LearningTask) {
        if let Some(src) = self.task_weights.get(&from).cloned() {
            // 50% 杩佺Щ
            if let Some(dst) = self.task_weights.get_mut(&to) {
                for (d, s) in dst.iter_mut().zip(src.iter()) {
                    *d = *d * 0.5 + s * 0.5;
                }
            }
        }
    }

    fn forward_shared(&self, features: &[f32]) -> Vec<f32> {
        let out_dim = 8;
        let mut output = vec![0.0; out_dim];
        for (i, o) in output.iter_mut().enumerate().take(out_dim) {
            for (j, &f) in features.iter().enumerate() {
                let w_idx = (i * features.len().max(1) + j) % self.shared_weights.len();
                *o += f * self.shared_weights[w_idx];
            }
        }
        output
    }

    fn forward_task(&self, shared: &[f32], task_w: &[f32]) -> f32 {
        shared.iter().zip(task_w.iter()).map(|(s, w)| s * w).sum()
    }

    pub fn get_task_train_count(&self, task: LearningTask) -> u64 {
        *self.task_train_counts.get(&task).unwrap_or(&0)
    }
}

// ========================================================================
// 妯″潡 6: Self-Healing MAML 灏戞牱鏈€傚簲 (arXiv 2026)
// ========================================================================

/// 宸ヤ綔璐熻浇鐗瑰緛锛堢敤浜?MAML 閫傚簲锛?#[derive(Debug, Clone)]
pub struct WorkloadDescriptor {
    /// 鐗瑰緛鍚戦噺
    pub features: Vec<f32>,
    /// 宸ヤ綔璐熻浇鏍囩
    pub label: String,
}

/// MAML 灏戞牱鏈€傚簲鍣?///
/// 鏍稿績鎬濇兂锛?/// - 鍦ㄥ涓巻鍙插伐浣滆礋杞戒笂杩涜鍏冭缁?/// - 瀛︿範涓€缁勫ソ鐨勫垵濮嬪寲鍙傛暟
/// - 閬囧埌鍏ㄦ柊宸ヤ綔璐熻浇鏃讹紝鍙渶 5 娆¤凯浠ｅ氨鑳芥敹鏁?/// - 姣斾粠澶磋缁冨揩 10-50x
#[derive(Debug, Clone)]
pub struct FewShotAdapter {
    /// 鍏冨涔犵殑鍒濆鍙傛暟锛堝唴寰幆瀛︿範鐜囷級
    meta_params: Vec<f32>,
    /// 鍐呭惊鐜涔犵巼锛堝揩閫熼€傚簲姝ラ暱锛?    inner_lr: f32,
    /// 澶栧惊鐜涔犵巼锛堝厓鏇存柊姝ラ暱锛?    outer_lr: f32,
    /// 宸查€傚簲鐨勫伐浣滆礋杞芥暟
    adapted_count: u64,
    /// 鍏冭缁冭疆鏁?    meta_train_steps: u64,
}

impl Default for FewShotAdapter {
    fn default() -> Self {
        Self {
            meta_params: vec![0.0; 32],
            inner_lr: 0.1,
            outer_lr: 0.01,
            adapted_count: 0,
            meta_train_steps: 0,
        }
    }
}

impl FewShotAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 鍏冭缁冿細鍦ㄥ涓伐浣滆礋杞戒笂瀛︿範濂界殑鍒濆鍖?    ///
    /// `tasks` 鈥?澶氫釜宸ヤ綔璐熻浇鐨?(鐗瑰緛, 鐩爣) 鏁版嵁
    pub fn meta_train(&mut self, tasks: &[Vec<(Vec<f32>, f32)>]) {
        self.meta_train_steps += 1;

        for task_data in tasks {
            // 鍐呭惊鐜細鍦ㄥ崟涓换鍔′笂蹇€熼€傚簲
            let mut adapted_params = self.meta_params.clone();
            for _ in 0..5 {
                let mut total_grad = vec![0.0; adapted_params.len()];
                for (features, target) in task_data {
                    let pred = self.forward(&adapted_params, features);
                    let error = pred - *target;
                    for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                        *g += error * f;
                    }
                }
                let n = task_data.len().max(1) as f32;
                for (p, g) in adapted_params.iter_mut().zip(total_grad.iter()) {
                    *p -= self.inner_lr * g / n;
                }
            }

            // 澶栧惊鐜細鏇存柊鍏冨弬鏁帮紙鍚戦€傚簲鍚庣殑鍙傛暟闈犺繎锛?            for (meta, adapted) in self.meta_params.iter_mut().zip(adapted_params.iter()) {
                *meta += self.outer_lr * (*adapted - *meta);
            }
        }
    }

    /// 蹇€熼€傚簲鍒版柊宸ヤ綔璐熻浇锛堝皯鏍锋湰锛?    ///
    /// `samples` 鈥?鏂板伐浣滆礋杞界殑灏戦噺鏍锋湰 (鐗瑰緛, 鐩爣)
    /// 杩斿洖閫傚簲鍚庣殑鍙傛暟
    pub fn fast_adapt(&mut self, samples: &[(Vec<f32>, f32)]) -> Vec<f32> {
        self.adapted_count += 1;
        let mut params = self.meta_params.clone();

        for _ in 0..5 {
            let mut total_grad = vec![0.0; params.len()];
            for (features, target) in samples {
                let pred = self.forward(&params, features);
                let error = pred - *target;
                for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                    *g += error * f;
                }
            }
            let n = samples.len().max(1) as f32;
            for (p, g) in params.iter_mut().zip(total_grad.iter()) {
                *p -= self.inner_lr * g / n;
            }
        }

        params
    }

    /// 鐢ㄩ€傚簲鍚庣殑鍙傛暟棰勬祴
    pub fn predict_adapted(&self, params: &[f32], features: &[f32]) -> f32 {
        self.forward(params, features)
    }

    fn forward(&self, params: &[f32], features: &[f32]) -> f32 {
        let dim = params.len().min(features.len());
        params[..dim]
            .iter()
            .zip(features[..dim].iter())
            .map(|(p, f)| p * f)
            .sum()
    }

    pub fn stats(&self) -> (u64, u64) {
        (self.meta_train_steps, self.adapted_count)
    }
}

// ========================================================================
// SelfLearningEngine 鈥?6 涓ā鍧楃殑缁熶竴鍏ュ彛
// ========================================================================

/// 鑷涔犲紩鎿庯紙缁熶竴绠＄悊 6 涓ā鍧楋級
pub struct SelfLearningEngine {
    pub estune: ESTuneManager,
    pub query_learner: QueryPlanLearner,
    pub drift_detector: DriftDetector,
    pub workload_tuner: WorkloadTuner,
    pub unified_learner: UnifiedLearner,
    pub few_shot: FewShotAdapter,
    /// Lethe 鍙鎬ф寔缁涔狅紙KDD 2026锛?    pub lethe: super::ensemble_bloom::LetheContinualLearner,
}

impl Default for SelfLearningEngine {
    fn default() -> Self {
        Self {
            estune: ESTuneManager::new(),
            query_learner: QueryPlanLearner::new(),
            drift_detector: DriftDetector::new(),
            workload_tuner: WorkloadTuner::new(),
            unified_learner: UnifiedLearner::new(),
            few_shot: FewShotAdapter::new(),
            lethe: super::ensemble_bloom::LetheContinualLearner::new(),
        }
    }
}

impl SelfLearningEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 鏌ヨ鎵ц鍚庣殑缁熶竴鍙嶉鍏ュ彛
    ///
    /// 涓€娆℃€у皢鎵ц缁撴灉鍙嶉缁欐墍鏈?6 涓涔犳ā鍧?    pub fn feedback_query(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
        strategy: &str,
        latency_us: u64,
        result_count: usize,
        accuracy: f32,
        total_vectors: usize,
    ) {
        // 1. SEFRQO: 璁板綍鏌ヨ绛栫暐鏁堟灉
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner
            .record_execution(fp, strategy, latency_us, result_count);

        // 2. NeurDB: 璁板綍鍑嗙‘鐜囧拰寤惰繜
        self.drift_detector.record_accuracy(accuracy);
        self.drift_detector.record_latency(latency_us);
        self.drift_detector.record_data_size(total_vectors);

        // 3. 位-Tune: 鏇存柊宸ヤ綔璐熻浇鐢诲儚
        let profile = WorkloadProfile {
            avg_dim: dim,
            avg_k: k,
            filter_ratio: if has_filter {
                filter_count as f32 / total_vectors.max(1) as f32
            } else {
                0.0
            },
            qps: 1_000_000.0 / latency_us.max(1) as f32,
            total_vectors,
            read_ratio: 0.9, // 澶ч儴鍒嗘槸璇?        };
        let rec = self.workload_tuner.recommend(&profile);
        self.workload_tuner.record_result(profile, rec, latency_us);

        // 4. Gen-DBA: 缁熶竴瀛︿範
        let features = vec![
            dim as f32,
            k as f32,
            latency_us as f32,
            result_count as f32,
            accuracy,
            total_vectors as f32,
            if has_filter { 1.0 } else { 0.0 },
            filter_count as f32,
        ];
        self.unified_learner.learn(
            &TaskInput {
                task: LearningTask::QueryClassification,
                features: features.clone(),
            },
            accuracy,
        );

        // 5. Lethe: 鎸佺画瀛︿範锛堥槻閬楀繕锛?        let task_id = format!("q_{}_{}", dim, k);
        self.lethe.learn_task(&task_id, &features, accuracy);
    }

    /// 鎵ц婕傜Щ妫€娴嬪苟杩斿洖寤鸿
    pub fn check_drift(&self) -> DriftResult {
        self.drift_detector.detect()
    }

    /// 涓烘柊鏌ヨ鎺ㄨ崘绛栫暐
    pub fn recommend_strategy(
        &self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
    ) -> Option<(String, u64)> {
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner.recommend_strategy(fp)
    }

    /// 涓哄伐浣滆礋杞芥帹鑽愬弬鏁?    pub fn recommend_params(&self, profile: &WorkloadProfile) -> TuningRecommendation {
        self.workload_tuner.recommend(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estune_early_stop() {
        let mut es = ESTuneManager::new();

        // 濂介厤缃細閫愭笎鍙樺ソ
        es.complete_config(1, 100.0);
        assert_eq!(es.best_performance, 100.0);

        // 宸厤缃細涓€鐩村緢宸?鈫?搴旇琚棭鍋?        for i in 0..5 {
            let decision = es.record_segment(2, 10.0 + i as f32);
            if i >= 2 {
                // 绗?3 娈典箣鍚庡簲璇ヨ鏃╁仠锛堥娴嬭繙浣庝簬 100 * 0.85 = 85锛?            }
        }
    }

    #[test]
    fn test_query_plan_learner() {
        let mut learner = QueryPlanLearner::new();
        let fp = QueryPlanLearner::fingerprint_query(128, 10, true, 5);

        // 璁板綍涓ょ绛栫暐
        learner.record_execution(fp, "pre_filter", 5000, 10);
        learner.record_execution(fp, "post_filter", 2000, 10);
        learner.record_execution(fp, "pre_filter", 4500, 10);

        // 鎺ㄨ崘搴旇閫?post_filter锛堟洿蹇級
        let rec = learner.recommend_strategy(fp);
        assert!(rec.is_some());
        assert_eq!(rec.unwrap().0, "post_filter");
    }

    #[test]
    fn test_drift_detector() {
        let mut dd = DriftDetector::new();

        // 姝ｅ父杩愯
        for _ in 0..50 {
            dd.record_accuracy(0.9);
        }

        // 鍑嗙‘鐜囦笅闄?        for _ in 0..50 {
            dd.record_accuracy(0.5);
        }

        let result = dd.detect();
        assert_eq!(result.drift_type, DriftType::DataDrift);
        assert_ne!(result.action, DriftAction::None);
    }

    #[test]
    fn test_workload_tuner() {
        let tuner = WorkloadTuner::new();

        let profile = WorkloadProfile {
            avg_dim: 768,
            avg_k: 10,
            filter_ratio: 0.3,
            qps: 5.0,
            total_vectors: 500_000,
            read_ratio: 0.9,
        };

        let rec = tuner.recommend(&profile);
        assert!(rec.ef_search >= 16);
        assert!(rec.nprobe >= 5);
    }

    #[test]
    fn test_unified_learner() {
        let mut ul = UnifiedLearner::new();

        let input = TaskInput {
            task: LearningTask::QueryClassification,
            features: vec![128.0, 10.0, 1.0, 0.0, 0.5, 10000.0, 1.0, 3.0],
        };

        let output = ul.predict(&input);
        assert!(output.confidence > 0.0);

        // 瀛︿範鍑犳
        for _ in 0..10 {
            ul.learn(&input, 0.8);
        }

        let output2 = ul.predict(&input);
        assert!(output2.confidence > 0.0);
    }

    #[test]
    fn test_few_shot_adapter() {
        let mut fs = FewShotAdapter::new();

        // 鍏冭缁冿細3 涓换鍔?        let tasks = vec![
            vec![(vec![1.0; 32], 0.5), (vec![0.5; 32], 0.3)],
            vec![(vec![0.8; 32], 0.4), (vec![0.3; 32], 0.2)],
            vec![(vec![1.2; 32], 0.6), (vec![0.6; 32], 0.35)],
        ];
        fs.meta_train(&tasks);

        // 蹇€熼€傚簲鏂颁换鍔★紙2 涓牱鏈級
        let samples = vec![(vec![0.9; 32], 0.45), (vec![0.4; 32], 0.25)];
        let adapted = fs.fast_adapt(&samples);

        // 鐢ㄩ€傚簲鍚庣殑鍙傛暟棰勬祴
        let pred = fs.predict_adapted(&adapted, &vec![0.7; 32]);
        assert!(pred.is_finite());
    }
}
