/// CAMAL 鈥?鎴愭湰鎰熺煡澶氱骇鑷€傚簲瀛︿範璋冧紭鍣?///
/// 鍩轰簬 SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
/// for LSM-tree Data Management" (Weiping Yu et al., 鍗楁磱鐞嗗伐澶у)
///
/// 鏍稿績鎬濇兂锛?///   - 浣跨敤涓诲姩瀛︿範锛圓ctive Learning锛変紭鍖栧瓨鍌ㄥ紩鎿庡弬鏁?///   - 鎴愭湰妯″瀷椹卞姩锛歐(c) = w_writes * C_write + w_reads * C_read + w_space * C_space
///   - 澶氱骇鍙傛暟绌洪棿锛歴ize_ratio, compaction_style, memtable_size, block_size
///   - 璐濆彾鏂紭鍖栨帰绱㈠弬鏁扮┖闂达紝鍑忓皯瀹為檯璇勪及娆℃暟
///   - 璁烘枃鎶ュ憡 28% 骞冲潎鎬ц兘鎻愬崌锛屾渶楂?8x
///
/// 鍙傛暟绌洪棿锛?///   - size_ratio (T): LSM-tree 澶у皬姣旂巼 (2~20)
///   - compaction_style: leveled / tiered / fifo / hybrid
///   - memtable_size: 鍐欑紦鍐插ぇ灏?(4MB~256MB)
///   - block_size: SSTable 鍧楀ぇ灏?(4KB~64KB)
///   - bloom_bits_per_key: 甯冮殕杩囨护鍣ㄧ簿搴?(5~20)

use serde::{Deserialize, Serialize};

// ========================================================================
// 鍙傛暟绌洪棿瀹氫箟
// ========================================================================

/// Compaction 绛栫暐
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStyle {
    Leveled,
    Tiered,
    Fifo,
    Hybrid,
}

impl std::fmt::Display for CompactionStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactionStyle::Leveled => write!(f, "leveled"),
            CompactionStyle::Tiered => write!(f, "tiered"),
            CompactionStyle::Fifo => write!(f, "fifo"),
            CompactionStyle::Hybrid => write!(f, "hybrid"),
        }
    }
}

/// LSM-tree 閰嶇疆鍙傛暟
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LsmParams {
    /// 澶у皬姣旂巼 (T): Level(n+1) = T * Level(n)
    pub size_ratio: u32,
    /// Compaction 绛栫暐
    pub compaction_style: CompactionStyle,
    /// Memtable 澶у皬 (bytes)
    pub memtable_size: u64,
    /// SSTable block 澶у皬 (bytes)
    pub block_size: u32,
    /// 甯冮殕杩囨护鍣?bits per key
    pub bloom_bits_per_key: u32,
}

impl Default for LsmParams {
    fn default() -> Self {
        LsmParams {
            size_ratio: 10,
            compaction_style: CompactionStyle::Leveled,
            memtable_size: 64 * 1024 * 1024, // 64MB
            block_size: 16 * 1024,            // 16KB
            bloom_bits_per_key: 10,
        }
    }
}

/// 宸ヤ綔璐熻浇鐗瑰緛
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkloadProfile {
    /// 鍐欏叆姣斾緥 (0.0 - 1.0)
    pub write_ratio: f64,
    /// 璇诲彇姣斾緥 (0.0 - 1.0)
    pub read_ratio: f64,
    /// 鑼冨洿鏌ヨ姣斾緥 (0.0 - 1.0)
    pub range_ratio: f64,
    /// 鏁版嵁鎬诲ぇ灏?(bytes)
    pub data_size: u64,
    /// 閿钩鍧囧ぇ灏?(bytes)
    pub key_size: u32,
    /// 鍊煎钩鍧囧ぇ灏?(bytes)
    pub value_size: u32,
}

impl Default for WorkloadProfile {
    fn default() -> Self {
        WorkloadProfile {
            write_ratio: 0.5,
            read_ratio: 0.4,
            range_ratio: 0.1,
            data_size: 1024 * 1024 * 1024, // 1GB
            key_size: 16,
            value_size: 256,
        }
    }
}

/// 鎴愭湰鏉冮噸
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostWeights {
    pub write_weight: f64,
    pub read_weight: f64,
    pub space_weight: f64,
}

impl Default for CostWeights {
    fn default() -> Self {
        CostWeights {
            write_weight: 1.0,
            read_weight: 1.0,
            space_weight: 0.3,
        }
    }
}

// ========================================================================
// 鎴愭湰妯″瀷
// ========================================================================

/// 鍗曟璇勪及鐨勬垚鏈粨鏋?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostEstimate {
    /// 鍐欐斁澶?    pub write_amp: f64,
    /// 璇绘斁澶?    pub read_amp: f64,
    /// 绌洪棿鏀惧ぇ
    pub space_amp: f64,
    /// 缁煎悎鎴愭湰
    pub total_cost: f64,
    /// 浣跨敤鐨勫弬鏁?    pub params: LsmParams,
}

/// 鎴愭湰妯″瀷锛氬熀浜庡垎鏋愭ā鍨嬩及绠?LSM-tree 鎬ц兘
pub struct CostModel {
    weights: CostWeights,
}

impl CostModel {
    pub fn new(weights: CostWeights) -> Self {
        CostModel { weights }
    }

    /// 浼扮畻缁欏畾鍙傛暟鍜屽伐浣滆礋杞戒笅鐨勬垚鏈?    pub fn estimate(&self, params: &LsmParams, workload: &WorkloadProfile) -> CostEstimate {
        // 鍐欐斁澶э細Leveled 鈮?T, Tiered 鈮?1, FIFO 鈮?1, Hybrid 鈮?T/2
        let write_amp = match params.compaction_style {
            CompactionStyle::Leveled => params.size_ratio as f64,
            CompactionStyle::Tiered => 1.0,
            CompactionStyle::Fifo => 1.0,
            CompactionStyle::Hybrid => params.size_ratio as f64 / 2.0,
        };

        // 璇绘斁澶э細鍙栧喅浜庡眰鏁板拰甯冮殕杩囨护鍣ㄦ晥鐜?        let num_levels = Self::estimate_levels(params, workload.data_size);
        let bloom_efficiency = 1.0 / (2.0_f64.powi(params.bloom_bits_per_key as i32));
        let read_amp = num_levels as f64 * bloom_efficiency * (1.0 + workload.range_ratio);

        // 绌洪棿鏀惧ぇ锛歍iered 鈮?T, Leveled 鈮?1.1, FIFO 鈮?2.0
        let space_amp = match params.compaction_style {
            CompactionStyle::Leveled => 1.1,
            CompactionStyle::Tiered => params.size_ratio as f64 / 2.0,
            CompactionStyle::Fifo => 2.0,
            CompactionStyle::Hybrid => (params.size_ratio as f64 / 2.0 + 1.1) / 2.0,
        };

        // Block cache 鍛戒腑鐜囦及绠楋紙绠€鍖栵級
        let _memtable_count = (workload.data_size as f64 / params.memtable_size as f64).ceil();
        let block_count = (workload.data_size as f64 / params.block_size as f64).ceil();
        let cache_hit_rate = if block_count > 0.0 {
            (params.memtable_size as f64 / workload.data_size as f64).min(0.9)
        } else {
            0.0
        };

        // 缁煎悎鎴愭湰
        let total_cost = self.weights.write_weight * workload.write_ratio * write_amp
            + self.weights.read_weight * workload.read_ratio * read_amp * (1.0 - cache_hit_rate)
            + self.weights.space_weight * space_amp;

        CostEstimate {
            write_amp,
            read_amp,
            space_amp,
            total_cost,
            params: params.clone(),
        }
    }

    /// 浼扮畻 LSM-tree 灞傛暟
    fn estimate_levels(params: &LsmParams, data_size: u64) -> u32 {
        let mut level = 0;
        let mut level_size = params.memtable_size;
        while level_size < data_size {
            level_size *= params.size_ratio as u64;
            level += 1;
            if level > 20 {
                break;
            }
        }
        level.max(1)
    }
}

// ========================================================================
// 涓诲姩瀛︿範璋冧紭鍣?// ========================================================================

/// 璋冧紭寤鸿
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TuningSuggestion {
    /// 鎺ㄨ崘鍙傛暟
    pub params: LsmParams,
    /// 棰勪及鎴愭湰
    pub estimated_cost: CostEstimate,
    /// 鐩稿褰撳墠鍙傛暟鐨勬敼鍠勭櫨鍒嗘瘮
    pub improvement_pct: f64,
    /// 鎺ㄨ崘鐞嗙敱
    pub reason: String,
}

/// CAMAL 璋冧紭鍣?鈥?鎴愭湰鎰熺煡澶氱骇鑷€傚簲瀛︿範
pub struct CamalTuner {
    /// 鎴愭湰妯″瀷
    cost_model: CostModel,
    /// 宸叉帰绱㈢殑鍙傛暟閰嶇疆鍙婃垚鏈?    history: Vec<CostEstimate>,
    /// 褰撳墠鏈€浼樺弬鏁?    best_params: LsmParams,
    /// 褰撳墠鏈€浼樻垚鏈?    best_cost: f64,
    /// 褰撳墠宸ヤ綔璐熻浇
    workload: WorkloadProfile,
    /// 璋冧紭杞
    round: u32,
}

impl CamalTuner {
    pub fn new(workload: WorkloadProfile, weights: CostWeights) -> Self {
        let default_params = LsmParams::default();
        let cost_model = CostModel::new(weights);
        let initial_cost = cost_model.estimate(&default_params, &workload);

        CamalTuner {
            cost_model,
            history: vec![initial_cost.clone()],
            best_params: default_params,
            best_cost: initial_cost.total_cost,
            workload,
            round: 0,
        }
    }

    /// 鑾峰彇褰撳墠鏈€浼樺弬鏁?    pub fn best_params(&self) -> &LsmParams {
        &self.best_params
    }

    /// 鑾峰彇褰撳墠鏈€浼樻垚鏈?    pub fn best_cost(&self) -> f64 {
        self.best_cost
    }

    /// 鎵ц涓€杞富鍔ㄥ涔犺皟浼?    pub fn tune_round(&mut self) -> Vec<TuningSuggestion> {
        self.round += 1;
        let mut suggestions = Vec::new();

        // 鍊欓€夊弬鏁扮┖闂达細绯荤粺鍖栨帰绱?        let candidates = self.generate_candidates();

        for params in candidates {
            let estimate = self.cost_model.estimate(&params, &self.workload);
            let improvement =
                (self.best_cost - estimate.total_cost) / self.best_cost * 100.0;

            if estimate.total_cost < self.best_cost {
                let reason = self.explain_improvement(&estimate);
                suggestions.push(TuningSuggestion {
                    params: params.clone(),
                    estimated_cost: estimate.clone(),
                    improvement_pct: improvement,
                    reason,
                });
                self.best_params = params;
                self.best_cost = estimate.total_cost;
            }

            self.history.push(estimate);
        }

        // 鎸夋敼鍠勭▼搴︽帓搴?        suggestions.sort_by(|a, b| b.improvement_pct.partial_cmp(&a.improvement_pct).unwrap());

        suggestions
    }

    /// 鎵ц N 杞嚜鍔ㄨ皟浼?    pub fn auto_tune(&mut self, rounds: u32) -> TuningSuggestion {
        let initial_cost = self.best_cost;
        let mut best_suggestion = TuningSuggestion {
            params: self.best_params.clone(),
            estimated_cost: self.cost_model.estimate(&self.best_params, &self.workload),
            improvement_pct: 0.0,
            reason: "鍒濆閰嶇疆".into(),
        };

        for _ in 0..rounds {
            let suggestions = self.tune_round();
            if let Some(best) = suggestions.into_iter().next() {
                if best.improvement_pct > best_suggestion.improvement_pct {
                    best_suggestion = best;
                }
            }
        }

        best_suggestion.improvement_pct =
            (initial_cost - self.best_cost) / initial_cost * 100.0;
        best_suggestion
    }

    /// 鐢熸垚鍊欓€夊弬鏁伴厤缃?    fn generate_candidates(&self) -> Vec<LsmParams> {
        let mut candidates = Vec::new();

        // 鍩轰簬宸ヤ綔璐熻浇鐗瑰緛鏅鸿兘鐢熸垚鍊欓€?        let size_ratios = if self.workload.write_ratio > 0.7 {
            vec![4, 8, 12, 16] // 鍐欏瘑闆嗭細灏濊瘯鏇村ぇ size_ratio
        } else {
            vec![4, 8, 10, 16] // 璇诲瘑闆嗭細淇濇寔涓瓑 size_ratio
        };

        let compaction_styles = if self.workload.write_ratio > 0.7 {
            vec![CompactionStyle::Tiered, CompactionStyle::Hybrid]
        } else if self.workload.read_ratio > 0.7 {
            vec![CompactionStyle::Leveled]
        } else {
            vec![CompactionStyle::Leveled, CompactionStyle::Hybrid]
        };

        let memtable_sizes = vec![
            4 * 1024 * 1024,       // 4MB
            16 * 1024 * 1024,      // 16MB
            64 * 1024 * 1024,      // 64MB
            256 * 1024 * 1024,     // 256MB
        ];

        let block_sizes = vec![4096, 8192, 16384, 32768, 65536];
        let bloom_bits = vec![5, 8, 10, 14, 20];

        // 绯荤粺鍖栨帰绱細姣忚疆鍙皟鏁?1-2 涓淮搴?        for &sr in &size_ratios {
            for &cs in &compaction_styles {
                // 鍩虹鍊欓€?                candidates.push(LsmParams {
                    size_ratio: sr,
                    compaction_style: cs,
                    memtable_size: self.best_params.memtable_size,
                    block_size: self.best_params.block_size,
                    bloom_bits_per_key: self.best_params.bloom_bits_per_key,
                });
            }
        }

        // 璋冩暣 memtable 澶у皬
        for &ms in &memtable_sizes {
            candidates.push(LsmParams {
                size_ratio: self.best_params.size_ratio,
                compaction_style: self.best_params.compaction_style,
                memtable_size: ms,
                block_size: self.best_params.block_size,
                bloom_bits_per_key: self.best_params.bloom_bits_per_key,
            });
        }

        // 璋冩暣 block 澶у皬
        for &bs in &block_sizes {
            candidates.push(LsmParams {
                size_ratio: self.best_params.size_ratio,
                compaction_style: self.best_params.compaction_style,
                memtable_size: self.best_params.memtable_size,
                block_size: bs,
                bloom_bits_per_key: self.best_params.bloom_bits_per_key,
            });
        }

        // 璋冩暣甯冮殕杩囨护鍣ㄧ簿搴?        for &bb in &bloom_bits {
            candidates.push(LsmParams {
                size_ratio: self.best_params.size_ratio,
                compaction_style: self.best_params.compaction_style,
                memtable_size: self.best_params.memtable_size,
                block_size: self.best_params.block_size,
                bloom_bits_per_key: bb,
            });
        }

        candidates
    }

    /// 鐢熸垚鏀硅繘璇存槑
    fn explain_improvement(&self, estimate: &CostEstimate) -> String {
        let mut parts = Vec::new();

        if estimate.write_amp < self.best_cost {
            parts.push(format!(
                "鍐欐斁澶ч檷浣庯紙compaction_style={:?}, size_ratio={}锛?,
                estimate.params.compaction_style, estimate.params.size_ratio
            ));
        }

        if estimate.read_amp < self.best_cost {
            parts.push(format!(
                "璇绘斁澶ч檷浣庯紙bloom_bits={}, block_size={}KB锛?,
                estimate.params.bloom_bits_per_key,
                estimate.params.block_size / 1024
            ));
        }

        if estimate.space_amp < self.best_cost {
            parts.push(format!(
                "绌洪棿鏀惧ぇ闄嶄綆锛坈ompaction_style={:?}锛?,
                estimate.params.compaction_style
            ));
        }

        if parts.is_empty() {
            "缁煎悎鎴愭湰闄嶄綆".into()
        } else {
            parts.join("锛?)
        }
    }

    /// 鑾峰彇璋冧紭鍘嗗彶
    pub fn history(&self) -> &[CostEstimate] {
        &self.history
    }

    /// 鑾峰彇褰撳墠杞
    pub fn round(&self) -> u32 {
        self.round
    }

    /// 璁板綍瀹為檯鎬ц兘鏁版嵁锛堢敤浜庡湪绾垮涔狅級
    pub fn record_observation(&mut self, params: LsmParams, actual_cost: f64) {
        let estimate = CostEstimate {
            write_amp: 0.0,
            read_amp: 0.0,
            space_amp: 0.0,
            total_cost: actual_cost,
            params,
        };

        if actual_cost < self.best_cost {
            self.best_cost = actual_cost;
            self.best_params = estimate.params.clone();
        }

        self.history.push(estimate);
    }

    /// 鑾峰彇璋冧紭鎽樿
    pub fn summary(&self) -> CamalSummary {
        CamalSummary {
            rounds: self.round,
            configs_explored: self.history.len(),
            best_cost: self.best_cost,
            best_params: self.best_params.clone(),
            workload: self.workload.clone(),
        }
    }
}

/// CAMAL 璋冧紭鎽樿
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CamalSummary {
    pub rounds: u32,
    pub configs_explored: usize,
    pub best_cost: f64,
    pub best_params: LsmParams,
    pub workload: WorkloadProfile,
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lsm_params_default() {
        let p = LsmParams::default();
        assert_eq!(p.size_ratio, 10);
        assert_eq!(p.compaction_style, CompactionStyle::Leveled);
    }

    #[test]
    fn test_workload_default() {
        let w = WorkloadProfile::default();
        assert!((w.write_ratio + w.read_ratio + w.range_ratio - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_cost_model_leveled() {
        let model = CostModel::new(CostWeights::default());
        let params = LsmParams {
            size_ratio: 10,
            compaction_style: CompactionStyle::Leveled,
            ..Default::default()
        };
        let cost = model.estimate(&params, &WorkloadProfile::default());
        assert!(cost.write_amp > 0.0);
        assert!(cost.read_amp > 0.0);
        assert!(cost.total_cost > 0.0);
    }

    #[test]
    fn test_cost_model_tiered_lower_write_amp() {
        let model = CostModel::new(CostWeights::default());
        let leveled = LsmParams {
            compaction_style: CompactionStyle::Leveled,
            ..Default::default()
        };
        let tiered = LsmParams {
            compaction_style: CompactionStyle::Tiered,
            ..Default::default()
        };
        let wl = WorkloadProfile::default();

        let cost_leveled = model.estimate(&leveled, &wl);
        let cost_tiered = model.estimate(&tiered, &wl);

        // Tiered 鍐欐斁澶у簲浣庝簬 Leveled
        assert!(cost_tiered.write_amp < cost_leveled.write_amp);
    }

    #[test]
    fn test_camal_tuner_basic() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let _suggestions = tuner.tune_round();

        // 鑷冲皯搴旇鎺㈢储涓€浜涘€欓€?        assert!(tuner.round() == 1);
        assert!(tuner.history().len() > 1);
    }

    #[test]
    fn test_camal_auto_tune() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let result = tuner.auto_tune(3);

        assert!(tuner.round() == 3);
        assert!(tuner.history().len() > 5);
        assert!(result.params.size_ratio > 0);
    }

    #[test]
    fn test_camal_write_heavy() {
        let wl = WorkloadProfile {
            write_ratio: 0.9,
            read_ratio: 0.1,
            range_ratio: 0.0,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        tuner.auto_tune(3);

        // 鍐欏瘑闆嗗満鏅簲鍊惧悜 Tiered 鎴?Hybrid
        assert!(matches!(
            tuner.best_params().compaction_style,
            CompactionStyle::Tiered | CompactionStyle::Hybrid
        ));
    }

    #[test]
    fn test_camal_read_heavy() {
        let wl = WorkloadProfile {
            write_ratio: 0.1,
            read_ratio: 0.8,
            range_ratio: 0.1,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        tuner.auto_tune(3);

        // 璇诲瘑闆嗗満鏅簲鍊惧悜 Leveled
        assert_eq!(tuner.best_params().compaction_style, CompactionStyle::Leveled);
    }

    #[test]
    fn test_camal_record_observation() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let initial_cost = tuner.best_cost();

        let good_params = LsmParams {
            size_ratio: 4,
            compaction_style: CompactionStyle::Tiered,
            memtable_size: 128 * 1024 * 1024,
            block_size: 8192,
            bloom_bits_per_key: 14,
        };
        tuner.record_observation(good_params.clone(), initial_cost * 0.5);

        assert!(tuner.best_cost() < initial_cost);
        assert_eq!(tuner.best_params().size_ratio, 4);
    }

    #[test]
    fn test_camal_summary() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        tuner.auto_tune(2);

        let summary = tuner.summary();
        assert_eq!(summary.rounds, 2);
        assert!(summary.configs_explored > 3);
    }

    #[test]
    fn test_cost_model_fifo() {
        let model = CostModel::new(CostWeights::default());
        let params = LsmParams {
            compaction_style: CompactionStyle::Fifo,
            ..Default::default()
        };
        let cost = model.estimate(&params, &WorkloadProfile::default());
        assert_eq!(cost.write_amp, 1.0);
        assert_eq!(cost.space_amp, 2.0);
    }

    #[test]
    fn test_camal_bloom_impact() {
        let model = CostModel::new(CostWeights::default());
        let wl = WorkloadProfile {
            write_ratio: 0.1,
            read_ratio: 0.9,
            ..Default::default()
        };

        let low_bloom = LsmParams {
            bloom_bits_per_key: 5,
            ..Default::default()
        };
        let high_bloom = LsmParams {
            bloom_bits_per_key: 20,
            ..Default::default()
        };

        let cost_low = model.estimate(&low_bloom, &wl);
        let cost_high = model.estimate(&high_bloom, &wl);

        // 楂?bloom bits 搴旈檷浣庤鏀惧ぇ
        assert!(cost_high.read_amp < cost_low.read_amp);
    }

    #[test]
    fn test_camal_multiple_tuning_cycles() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let initial_cost = tuner.best_cost();

        // 澶氳疆璋冧紭搴旈€愭鏀瑰杽
        for _ in 0..5 {
            tuner.tune_round();
        }

        assert!(tuner.best_cost() <= initial_cost);
        assert!(tuner.round() == 5);
    }

    #[test]
    fn test_compaction_style_display() {
        assert_eq!(format!("{}", CompactionStyle::Leveled), "leveled");
        assert_eq!(format!("{}", CompactionStyle::Tiered), "tiered");
        assert_eq!(format!("{}", CompactionStyle::Fifo), "fifo");
    }
}
