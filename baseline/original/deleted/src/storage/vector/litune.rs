/// LITune 鈥?RL 鑷姩璋冨弬绱㈠紩浼樺寲鍣?(PACMMOD 2025)
///
/// 鏍稿績鎬濇兂锛?/// 鐢?Deep RL (DRL) 鑷姩璋冧紭鍚戦噺绱㈠紩鍙傛暟锛坋f_search, M, nprobe 绛夛級锛?/// 涓嶉渶瑕佷汉宸ョ粡楠岋紝涓嶉渶瑕佸ぇ閲忚缁冩暟鎹€?///
/// 瀹炵幇鏂瑰紡锛?/// 1. 鐘舵€佺┖闂达細褰撳墠鍙傛暟 + 鏈€杩戞煡璇㈡€ц兘鎸囨爣锛堝欢杩熴€佸彫鍥炵巼锛?/// 2. 鍔ㄤ綔绌洪棿锛氬澶?鍑忓皬/淇濇寔姣忎釜鍙傛暟
/// 3. 濂栧姳鍑芥暟锛歳ecall / latency 鍔犳潈缁勫悎
/// 4. 绛栫暐锛歈-learning + epsilon-greedy 鎺㈢储
///
/// 浼樺娍锛?/// - 鐢ㄦ埛闆惰皟鍙傦紝鏁版嵁搴撹嚜浼樺寲
/// - 宓屽叆寮忎篃鑳借窇锛堢函鏁板€艰绠楋紝涓嶄緷璧?LLM锛?/// - 鍦ㄧ嚎瀛︿範锛屾寔缁€傚簲鏁版嵁鍒嗗竷鍙樺寲
use std::collections::HashMap;

/// 鍙皟鍙傛暟绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TunableParam {
    /// HNSW ef_search锛堟悳绱㈠搴︼級
    EfSearch,
    /// HNSW M锛堟瘡灞傛渶澶ц繛鎺ユ暟锛?    M,
    /// IVF nprobe锛堟悳绱㈡椂鎵弿鐨勮仛绫绘暟锛?    Nprobe,
    /// PQ m锛堝瓙绌洪棿鏁伴噺锛?    PqM,
}

/// 鍙傛暟鍔ㄤ綔
#[derive(Debug, Clone, Copy)]
enum ParamAction {
    /// 澧炲ぇ鍙傛暟
    Increase,
    /// 鍑忓皬鍙傛暟
    Decrease,
    /// 淇濇寔涓嶅彉
    Hold,
}

/// 鍙傛暟鑼冨洿
#[derive(Debug, Clone)]
pub struct ParamRange {
    pub min: usize,
    pub max: usize,
    pub step: usize,
}

/// 鏌ヨ鎬ц兘瑙傛祴鍊?#[derive(Debug, Clone)]
pub struct QueryObservation {
    /// 骞冲潎寤惰繜锛堝井绉掞級
    pub latency_us: f32,
    /// 鍙洖鐜囷紙0.0~1.0锛?    pub recall: f32,
    /// 鏌ヨ鏁伴噺
    pub query_count: usize,
}

/// LITune 閰嶇疆
#[derive(Debug, Clone)]
pub struct LiTuneConfig {
    /// 瀛︿範鐜?    pub learning_rate: f32,
    /// 鎶樻墸鍥犲瓙锛堟湭鏉ュ鍔辩殑鏉冮噸锛?    pub discount_factor: f32,
    /// 鍒濆鎺㈢储鐜?    pub initial_epsilon: f32,
    /// 鎺㈢储鐜囪“鍑?    pub epsilon_decay: f32,
    /// 鏈€灏忔帰绱㈢巼
    pub min_epsilon: f32,
    /// recall 鏉冮噸锛?.0~1.0锛岃秺澶ц秺閲嶈鍙洖鐜囷級
    pub recall_weight: f32,
    /// 寤惰繜鏉冮噸
    pub latency_weight: f32,
    /// 鐩爣寤惰繜锛堝井绉掞級锛屼綆浜庢鍊煎欢杩熶笉鍐嶆槸鐡堕
    pub target_latency_us: f32,
    /// 鍙傛暟鑼冨洿
    pub param_ranges: HashMap<TunableParam, ParamRange>,
}

impl Default for LiTuneConfig {
    fn default() -> Self {
        let mut param_ranges = HashMap::new();
        param_ranges.insert(
            TunableParam::EfSearch,
            ParamRange {
                min: 10,
                max: 500,
                step: 10,
            },
        );
        param_ranges.insert(
            TunableParam::M,
            ParamRange {
                min: 4,
                max: 64,
                step: 4,
            },
        );
        param_ranges.insert(
            TunableParam::Nprobe,
            ParamRange {
                min: 1,
                max: 64,
                step: 1,
            },
        );

        Self {
            learning_rate: 0.1,
            discount_factor: 0.95,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
            min_epsilon: 0.05,
            recall_weight: 0.7,
            latency_weight: 0.3,
            target_latency_us: 100.0,
            param_ranges,
        }
    }
}

/// Q-table 鏉＄洰锛氬弬鏁扮姸鎬?鈫?鍚勫姩浣滅殑 Q 鍊?#[derive(Debug, Clone, Default)]
struct QEntry {
    increase_q: f32,
    decrease_q: f32,
    hold_q: f32,
}

/// LITune RL 鑷姩璋冨弬鍣?pub struct LiTuneOptimizer {
    config: LiTuneConfig,
    /// 褰撳墠鍙傛暟鍊?    current_params: HashMap<TunableParam, usize>,
    /// Q-table锛氬弬鏁扮姸鎬佸搱甯?鈫?Q 鍊?    q_table: HashMap<u64, QEntry>,
    /// 鏈€杩戣娴嬪€?    last_observation: Option<QueryObservation>,
    /// 绱濂栧姳
    total_reward: f32,
    /// 璁粌杞暟
    training_steps: usize,
    /// 褰撳墠鎺㈢储鐜?    epsilon: f32,
    /// 濂栧姳鍘嗗彶锛堟粦鍔ㄧ獥鍙ｏ級
    reward_history: Vec<f32>,
}

impl LiTuneOptimizer {
    pub fn new(config: LiTuneConfig) -> Self {
        let mut current_params = HashMap::new();
        // 榛樿鍒濆鍙傛暟
        current_params.insert(TunableParam::EfSearch, 100);
        current_params.insert(TunableParam::M, 16);
        current_params.insert(TunableParam::Nprobe, 8);

        Self {
            epsilon: config.initial_epsilon,
            config,
            current_params,
            q_table: HashMap::new(),
            last_observation: None,
            total_reward: 0.0,
            training_steps: 0,
            reward_history: Vec::new(),
        }
    }

    /// 鑾峰彇褰撳墠鍙傛暟鍊?    pub fn get_param(&self, param: TunableParam) -> usize {
        self.current_params.get(&param).copied().unwrap_or(0)
    }

    /// 鑾峰彇鎵€鏈夊綋鍓嶅弬鏁?    pub fn get_params(&self) -> &HashMap<TunableParam, usize> {
        &self.current_params
    }

    /// 鐘舵€佸搱甯岋紙鍩轰簬褰撳墠鍙傛暟鍊硷級
    fn state_hash(&self) -> u64 {
        let mut h: u64 = 0;
        for (param, &value) in &self.current_params {
            h = h
                .wrapping_mul(31)
                .wrapping_add(*param as u64 as u64)
                .wrapping_add(value as u64);
        }
        h
    }

    /// 璁＄畻濂栧姳
    ///
    /// R = recall_weight * recall + latency_weight * latency_score
    /// 鍏朵腑 latency_score = 1.0 - min(latency / target_latency, 1.0)
    fn compute_reward(&self, obs: &QueryObservation) -> f32 {
        let recall_score = obs.recall;
        let latency_score = 1.0 - (obs.latency_us / self.config.target_latency_us).min(1.0);
        self.config.recall_weight * recall_score + self.config.latency_weight * latency_score
    }

    /// 閫夋嫨鍔ㄤ綔锛坋psilon-greedy 绛栫暐锛?    fn select_action(&self, state: u64) -> ParamAction {
        let entry = self.q_table.get(&state);

        // 绠€鏄撻殢鏈烘暟
        let rand_val = simple_rand(self.training_steps);
        if rand_val < self.epsilon {
            // 闅忔満鎺㈢储
            match (self.training_steps % 3) as usize {
                0 => ParamAction::Increase,
                1 => ParamAction::Decrease,
                _ => ParamAction::Hold,
            }
        } else {
            // 璐績锛氶€?Q 鍊兼渶澶х殑鍔ㄤ綔
            let entry = entry.cloned().unwrap_or_default();
            let max_q = entry.increase_q.max(entry.decrease_q).max(entry.hold_q);
            if entry.hold_q == max_q {
                ParamAction::Hold
            } else if entry.increase_q == max_q {
                ParamAction::Increase
            } else {
                ParamAction::Decrease
            }
        }
    }

    /// 鏇存柊 Q 鍊?    fn update_q_value(&mut self, state: u64, action: ParamAction, reward: f32, next_state: u64) {
        // Get next state Q values first (before mutable borrow)
        let max_next_q = self
            .q_table
            .get(&next_state)
            .map(|e| e.increase_q.max(e.decrease_q).max(e.hold_q))
            .unwrap_or(0.0);

        let entry = self.q_table.entry(state).or_default();
        let old_q = match action {
            ParamAction::Increase => &mut entry.increase_q,
            ParamAction::Decrease => &mut entry.decrease_q,
            ParamAction::Hold => &mut entry.hold_q,
        };

        let lr = self.config.learning_rate;
        let gamma = self.config.discount_factor;
        *old_q = *old_q + lr * (reward + gamma * max_next_q - *old_q);
    }

    /// 搴旂敤鍔ㄤ綔鍒板弬鏁?    fn apply_action(&mut self, action: ParamAction, param: TunableParam) {
        let range = match self.config.param_ranges.get(&param) {
            Some(r) => r,
            None => return,
        };
        let current = self.current_params.entry(param).or_insert(range.min);
        match action {
            ParamAction::Increase => {
                *current = (*current + range.step).min(range.max);
            }
            ParamAction::Decrease => {
                *current = current.saturating_sub(range.step).max(range.min);
            }
            ParamAction::Hold => {}
        }
    }

    /// 鍙嶉鏌ヨ鎬ц兘锛岃Е鍙戜竴杞?RL 璁粌
    ///
    /// 璋冪敤鏂瑰紡锛氭瘡娆℃墽琛屼竴鎵规煡璇㈠悗璋冪敤姝ゆ柟娉?    pub fn observe_and_update(&mut self, observation: QueryObservation) {
        let reward = self.compute_reward(&observation);
        self.total_reward += reward;
        self.reward_history.push(reward);
        if self.reward_history.len() > 1000 {
            self.reward_history.remove(0);
        }

        // 瀵规瘡涓彲璋冨弬鏁扮嫭绔嬭缁?        let state = self.state_hash();
        let params: Vec<TunableParam> = self.config.param_ranges.keys().copied().collect();
        for param in params {
            let action = self.select_action(state);
            self.apply_action(action, param);
            let next_state = self.state_hash();
            self.update_q_value(state, action, reward, next_state);
        }

        // 琛板噺鎺㈢储鐜?        self.epsilon = (self.epsilon * self.config.epsilon_decay).max(self.config.min_epsilon);
        self.training_steps += 1;
        self.last_observation = Some(observation);
    }

    /// 蹇€熶紭鍖栵細鎵归噺妯℃嫙璁粌锛堜笉闇€瑕佺湡瀹炴煡璇級
    ///
    /// 浣跨敤鍏堥獙鐭ヨ瘑鍒濆鍖?Q-table锛屽姞閫熸敹鏁?    pub fn warmup(&mut self, n_steps: usize) {
        // 妯℃嫙涓€浜涘吀鍨嬬殑鏌ヨ瑙傛祴鍊?        let scenarios = vec![
            QueryObservation {
                latency_us: 200.0,
                recall: 0.95,
                query_count: 100,
            }, // 楂樺欢杩熼珮鍙洖
            QueryObservation {
                latency_us: 50.0,
                recall: 0.70,
                query_count: 100,
            }, // 浣庡欢杩熶綆鍙洖
            QueryObservation {
                latency_us: 100.0,
                recall: 0.90,
                query_count: 100,
            }, // 骞宠　
            QueryObservation {
                latency_us: 300.0,
                recall: 0.98,
                query_count: 100,
            }, // 杩囧害鎼滅储
            QueryObservation {
                latency_us: 30.0,
                recall: 0.60,
                query_count: 100,
            }, // 鎼滅储涓嶈冻
        ];

        for i in 0..n_steps {
            let obs = scenarios[i % scenarios.len()].clone();
            self.observe_and_update(obs);
        }
    }

    /// 鑾峰彇浼樺寲鍣ㄧ粺璁?    pub fn stats(&self) -> LiTuneStats {
        LiTuneStats {
            training_steps: self.training_steps,
            epsilon: self.epsilon,
            total_reward: self.total_reward,
            avg_reward: if self.reward_history.is_empty() {
                0.0
            } else {
                self.reward_history.iter().sum::<f32>() / self.reward_history.len() as f32
            },
            q_table_size: self.q_table.len(),
            current_params: self.current_params.clone(),
        }
    }
}

/// 绠€鏄撲吉闅忔満鏁扮敓鎴愬櫒锛堜笉渚濊禆澶栭儴 rand 搴擄級
fn simple_rand(step: usize) -> f32 {
    let mut h = (step as u64)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    (h as f32) / (u64::MAX as f32)
}

/// LITune 缁熻
#[derive(Debug, Clone)]
pub struct LiTuneStats {
    pub training_steps: usize,
    pub epsilon: f32,
    pub total_reward: f32,
    pub avg_reward: f32,
    pub q_table_size: usize,
    pub current_params: HashMap<TunableParam, usize>,
}

// ========================================================================
// DOT 鈥?鍔ㄦ€佹棆閽€夋嫨 + RFECV 鍓灊 (VLDB 2025, Orange/Inria)
//
// 鏍稿績鎬濇兂锛?// - 鏁版嵁搴撴湁鏁扮櫨涓彲璋冨弬鏁帮紝浣嗗彧鏈夊皯鏁板鎬ц兘鏈夋樉钁楀奖鍝?// - 鐢ㄩ€掑綊鐗瑰緛娑堥櫎锛圧FECV锛夎嚜鍔ㄨ瘑鍒噸瑕佸弬鏁?// - 鐢ㄤ技鐒舵瘮妫€楠岋紙LRT锛夊钩琛℃帰绱笌鍒╃敤
// - 鍑忓皯鎼滅储绌洪棿 鈫?璋冨弬鏀舵暃鏇村揩
//
// 涓?LITune 鐨勫叧绯伙細
// - LITune 鎼滅储鎵€鏈夊弬鏁扮┖闂?// - DOT 鍏堝壀鎺変笉閲嶈鐨勫弬鏁帮紝鍐嶄氦缁?LITune 鎼滅储
// - 涓ら樁娈碉細DOT 鍓灊 鈫?LITune 绮捐皟
// ========================================================================

/// DOT 鍙傛暟閲嶈鎬ц瘎浼板櫒
#[derive(Debug, Clone)]
pub struct DotKnobSelector {
    /// 鍙傛暟閲嶈鎬у垎鏁?    importance_scores: HashMap<TunableParam, f32>,
    /// 姣忎釜鍙傛暟鐨勬€ц兘瑙傛祴锛堝弬鏁板€?鈫?寤惰繜锛?    observations: HashMap<TunableParam, Vec<(usize, f32)>>,
    /// 閲嶈鍙傛暟闃堝€硷紙楂樹簬姝ゅ€肩殑鍙傛暟琚涓洪噸瑕侊級
    importance_threshold: f32,
    /// 鏄惁宸插畬鎴愬垵濮嬭瘎浼?    evaluated: bool,
}

impl Default for DotKnobSelector {
    fn default() -> Self {
        let mut importance_scores = HashMap::new();
        let mut observations = HashMap::new();

        // 鍒濆鍖栨墍鏈夊弬鏁帮紙鎵€鏈夊弬鏁伴粯璁ゅ悓绛夐噸瑕侊級
        for param in [
            TunableParam::EfSearch,
            TunableParam::M,
            TunableParam::Nprobe,
            TunableParam::PqM,
        ] {
            importance_scores.insert(param, 1.0);
            observations.insert(param, Vec::new());
        }

        Self {
            importance_scores,
            observations,
            importance_threshold: 0.1,
            evaluated: false,
        }
    }
}

impl DotKnobSelector {
    pub fn new() -> Self {
        Self::default()
    }

    /// 璁板綍涓€娆″弬鏁?鎬ц兘瑙傛祴
    pub fn record_observation(&mut self, param: TunableParam, value: usize, latency_us: f32) {
        if let Some(obs) = self.observations.get_mut(&param) {
            obs.push((value, latency_us));
            // 鍙繚鐣欐渶杩?50 鏉?            if obs.len() > 50 {
                obs.remove(0);
            }
        }
    }

    /// RFECV锛氶€掑綊鐗瑰緛娑堥櫎璁＄畻鍙傛暟閲嶈鎬?    ///
    /// 瀵规瘡涓弬鏁帮紝璁＄畻"鏀瑰彉璇ュ弬鏁板€兼椂鎬ц兘鍙樺寲鐨勬柟宸?
    /// 鏂瑰樊瓒婂ぇ 鈫?璇ュ弬鏁板鎬ц兘褰卞搷瓒婂ぇ 鈫?瓒婇噸瑕?    pub fn evaluate_importance(&mut self) {
        for (param, obs) in &self.observations {
            if obs.len() < 3 {
                continue;
            }

            // 璁＄畻涓嶅悓鍙傛暟鍊间笅鐨勫钩鍧囨€ц兘
            let mut value_groups: HashMap<usize, Vec<f32>> = HashMap::new();
            for (val, lat) in obs {
                value_groups.entry(*val).or_default().push(*lat);
            }

            // 濡傛灉鍙湁涓€涓€?鈫?鏃犳硶璇勪及閲嶈鎬?            if value_groups.len() < 2 {
                continue;
            }

            // 璁＄畻缁勯棿鏂瑰樊锛堜笉鍚屽弬鏁板€煎鑷寸殑鎬ц兘宸紓锛?            let group_means: Vec<f32> = value_groups
                .values()
                .map(|lats| lats.iter().sum::<f32>() / lats.len() as f32)
                .collect();

            let overall_mean = group_means.iter().sum::<f32>() / group_means.len() as f32;
            let between_variance: f32 = group_means
                .iter()
                .map(|m| (m - overall_mean).powi(2))
                .sum::<f32>()
                / group_means.len() as f32;

            // 褰掍竴鍖栧埌 [0, 1]
            self.importance_scores
                .insert(*param, between_variance.sqrt().min(1.0));
        }

        self.evaluated = true;
    }

    /// 鑾峰彇閲嶈鍙傛暟鍒楄〃锛堣秴杩囬槇鍊肩殑锛?    pub fn important_params(&self) -> Vec<TunableParam> {
        self.importance_scores
            .iter()
            .filter(|(_, score)| **score > self.importance_threshold)
            .map(|(param, _)| *param)
            .collect()
    }

    /// 鑾峰彇涓嶉噸瑕佸弬鏁板垪琛紙鍙互蹇界暐鐨勶級
    pub fn unimportant_params(&self) -> Vec<TunableParam> {
        self.importance_scores
            .iter()
            .filter(|(_, score)| **score <= self.importance_threshold)
            .map(|(param, _)| *param)
            .collect()
    }

    /// 鑾峰彇鍙傛暟閲嶈鎬ф帓鍚?    pub fn ranked_params(&self) -> Vec<(TunableParam, f32)> {
        let mut ranked: Vec<_> = self
            .importance_scores
            .iter()
            .map(|(p, s)| (*p, *s))
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        ranked
    }

    /// 鏄惁宸插畬鎴愯瘎浼?    pub fn is_evaluated(&self) -> bool {
        self.evaluated
    }
}
