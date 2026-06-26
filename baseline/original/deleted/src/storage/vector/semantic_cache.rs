/// 璇箟缂撳瓨澧炲己 + RL RAG 妫€绱紭鍖栧櫒
///
/// 璁烘枃鏉ユ簮:
/// - Proximity (EuroMLSys 2025): 杩戜技 KV 缂撳瓨澶嶇敤鐩镐技鏌ヨ鐨勬绱㈢粨鏋滐紝寤惰繜闄?59%
/// - R3 (NeurIPS 2025): 鐢?RL 璁粌妫€绱㈠櫒锛屽熀浜?RAG 鏈€缁堢敓鎴愯川閲忚嚜鏀硅繘
/// - vCache (Berkeley): 姣忎釜缂撳瓨鏉＄洰鐙珛瀛︿範鏈€浼樼浉浼煎害闃堝€硷紝鏈夌悊璁烘纭€т繚璇?/// - SmartCache (NeurIPS 2025): 涓婁笅鏂囨劅鐭ュ杞璇濈紦瀛?+ 璇箟鎰熺煡娣樻卑绛栫暐
///
/// 鏍稿績鎬濇兂:
/// 1. 璇箟缂撳瓨: 瀵规煡璇㈠悜閲忓仛杩戜技鍖归厤锛屽鐢ㄧ浉浼兼煡璇㈢殑妫€绱㈢粨鏋?/// 2. RL 浼樺寲: 鏍规嵁妫€绱㈡晥鏋滆嚜鍔ㄨ皟鏁?ef/nprobe 绛夊弬鏁?/// 3. vCache 鍔ㄦ€侀槇鍊? 姣忎釜鏉＄洰鐙珛瀛︿範鏈€浼樺尮閰嶉槇鍊?/// 4. SmartCache 涓婁笅鏂? 澶氳疆瀵硅瘽涓€冭檻涓婁笅鏂囧尮閰?use std::collections::HashMap;
use std::time::Instant;

use super::distance::{distance, DistanceMetric};

/// 璇箟缂撳瓨鏉＄洰
#[derive(Debug, Clone)]
struct SemanticCacheEntry {
    /// 缂撳瓨鐨勬煡璇㈠悜閲?    query_vector: Vec<f32>,
    /// 缂撳瓨鐨勬绱㈢粨鏋?(id, score)
    results: Vec<(u64, f32)>,
    /// 鍒涘缓鏃堕棿
    created_at: Instant,
    /// 鍛戒腑娆℃暟
    hits: u64,
    /// 鐩镐技搴﹂槇鍊硷紙vCache 鍔ㄦ€佽皟鏁达細姣忎釜鏉＄洰鐙珛瀛︿範鏈€浼橀槇鍊硷級
    similarity_threshold: f32,
    /// vCache 璐ㄩ噺鍙嶉璁板綍 (鎺ュ彈娆℃暟, 鎷掔粷娆℃暟)
    vcache_accepts: u32,
    /// vCache 鎷掔粷娆℃暟锛堢敤鎴蜂笉婊℃剰浣嗗尮閰嶄簡锛?    vcache_rejects: u32,
}

/// vCache 鍔ㄦ€侀槇鍊肩鐞嗗櫒 (Berkeley)
///
/// 鏍稿績鎬濇兂锛?/// - 姣忎釜缂撳瓨鏉＄洰鐙珛缁存姢鑷繁鐨勭浉浼煎害闃堝€?/// - 濡傛灉鐢ㄦ埛鎺ュ彈浜嗙紦瀛樼粨鏋滐紙鍙嶉姝ｅ悜锛夆啋 闄嶄綆闃堝€硷紙鏇村鏉惧尮閰嶏級
/// - 濡傛灉鐢ㄦ埛鎷掔粷浜嗙紦瀛樼粨鏋滐紙鍙嶉璐熷悜锛夆啋 鎻愰珮闃堝€硷紙鏇翠弗鏍煎尮閰嶏級
/// - 鏈夌悊璁烘纭€т繚璇侊細鏀舵暃鍒版渶浼橀槇鍊?#[derive(Debug, Clone)]
pub struct VCacheThresholdManager {
    /// 鍏ㄥ眬榛樿闃堝€?    default_threshold: f32,
    /// 闃堝€艰皟鏁存闀?    step: f32,
    /// 鏈€灏忛槇鍊?    min_threshold: f32,
    /// 鏈€澶ч槇鍊?    max_threshold: f32,
}

impl Default for VCacheThresholdManager {
    fn default() -> Self {
        Self {
            default_threshold: 0.85,
            step: 0.02,
            min_threshold: 0.5,
            max_threshold: 0.99,
        }
    }
}

impl VCacheThresholdManager {
    pub fn new() -> Self { Self::default() }

    /// 鏍规嵁鍙嶉璋冩暣闃堝€?    pub fn adjust_threshold(&self, current: f32, accepted: bool) -> f32 {
        let new_threshold = if accepted {
            // 鐢ㄦ埛婊℃剰 鈫?鍙互鏇村鏉撅紙闄嶄綆闃堝€硷級
            (current - self.step).max(self.min_threshold)
        } else {
            // 鐢ㄦ埛涓嶆弧鎰?鈫?闇€瑕佹洿涓ユ牸锛堟彁楂橀槇鍊硷級
            (current + self.step).min(self.max_threshold)
        };
        new_threshold
    }

    pub fn default_threshold(&self) -> f32 { self.default_threshold }
}

/// SmartCache 涓婁笅鏂囨劅鐭ョ紦瀛樼鐞?(NeurIPS 2025)
///
/// 鏍稿績鎬濇兂锛?/// - 澶氳疆瀵硅瘽涓紝缂撳瓨鍖归厤涓嶄粎鐪嬪綋鍓嶆煡璇紝杩樼湅涓婁笅鏂?/// - 濡傛灉褰撳墠鏌ヨ鍜屼笂涓€杞煡璇㈢浉浼间笖涓婁笅鏂囦竴鑷?鈫?楂樼疆淇″害
/// - 涓婁笅鏂囦笉鍖归厤 鈫?闄嶄綆缃俊搴?/// - 璇箟鎰熺煡娣樻卑锛氱紦瀛樻弧鏃朵紭鍏堟窐姹拌涔変笂瀛ょ珛鐨勬潯鐩?#[derive(Debug, Clone)]
pub struct SmartCacheManager {
    /// 鏈€杩?N 杞殑鏌ヨ鍚戦噺锛堜笂涓嬫枃绐楀彛锛?    context_window: Vec<Vec<f32>>,
    /// 涓婁笅鏂囩獥鍙ｅぇ灏?    context_size: usize,
    /// 涓婁笅鏂囧尮閰嶆潈閲?    context_weight: f32,
}

impl Default for SmartCacheManager {
    fn default() -> Self {
        Self {
            context_window: Vec::new(),
            context_size: 5,
            context_weight: 0.3,
        }
    }
}

impl SmartCacheManager {
    pub fn new() -> Self { Self::default() }

    /// 璁板綍鏂颁竴杞煡璇㈠埌涓婁笅鏂囩獥鍙?    pub fn push_context(&mut self, query: &[f32]) {
        self.context_window.push(query.to_vec());
        if self.context_window.len() > self.context_size {
            self.context_window.remove(0);
        }
    }

    /// 璁＄畻涓婁笅鏂囨劅鐭ョ殑鍖归厤寰楀垎
    ///
    /// 缁煎悎褰撳墠鏌ヨ鍖归厤搴﹀拰涓婁笅鏂囪繛缁€?    pub fn context_aware_score(&self, query_similarity: f32, entry_context_age: usize) -> f32 {
        // 鍩虹鍒嗘暟 = 鏌ヨ鐩镐技搴?        let base_score = query_similarity;

        // 涓婁笅鏂囧姞鍒嗭細濡傛灉鏉＄洰鏄湪鏈€杩戠殑涓婁笅鏂囩獥鍙ｄ腑琚紦瀛樼殑
        let context_bonus = if entry_context_age < self.context_size {
            self.context_weight * (1.0 - entry_context_age as f32 / self.context_size as f32)
        } else {
            0.0
        };

        base_score + context_bonus
    }

    /// 璁＄畻鏉＄洰鐨勮涔夊绔嬪害锛堢敤浜庢窐姹板喅绛栵級
    ///
    /// 鍜屽叾浠栨潯鐩殑骞冲潎鐩镐技搴﹁秺浣?鈫?瓒婂绔?鈫?浼樺厛娣樻卑
    pub fn semantic_isolation(&self, entry_vector: &[f32], all_entries: &[Vec<f32>]) -> f32 {
        if all_entries.len() <= 1 { return 0.0; }

        let total_sim: f32 = all_entries.iter()
            .filter(|v| v.len() == entry_vector.len())
            .map(|v| {
                let dot: f32 = entry_vector.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                let norm_a: f32 = entry_vector.iter().map(|x| x * x).sum::<f32>().sqrt();
                let norm_b: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm_a > 0.0 && norm_b > 0.0 { dot / (norm_a * norm_b) } else { 0.0 }
            })
            .sum();

        // 骞冲潎鐩镐技搴﹁秺浣?鈫?瀛ょ珛搴﹁秺楂?        let avg_sim = total_sim / all_entries.len().max(1) as f32;
        1.0 - avg_sim
    }
}

/// RL 妫€绱㈠弬鏁扮姸鎬?#[derive(Debug, Clone)]
struct RetrievalState {
    /// 褰撳墠 ef_search 鍙傛暟
    ef_search: usize,
    /// 褰撳墠 nprobe 鍙傛暟
    nprobe: usize,
    /// 鍘嗗彶濂栧姳锛堟粦鍔ㄧ獥鍙ｏ級
    reward_history: Vec<f32>,
    /// 鎺㈢储鐜囷紙epsilon-greedy锛?    epsilon: f32,
}

/// RL 鍔ㄤ綔: 鍙傛暟璋冩暣鏂瑰悜
#[derive(Debug, Clone, Copy)]
enum RetrievalAction {
    /// 澧炲ぇ ef/nprobe锛堣拷姹傛洿楂樺彫鍥炵巼锛?    Increase,
    /// 鍑忓皬 ef/nprobe锛堣拷姹傛洿浣庡欢杩燂級
    Decrease,
    /// 淇濇寔涓嶅彉
    Hold,
}

/// 璇箟缂撳瓨 + RL 妫€绱紭鍖栧櫒閰嶇疆
#[derive(Debug, Clone)]
pub struct SemanticCacheConfig {
    /// 缂撳瓨鍛戒腑鐩镐技搴﹂槇鍊硷紙浣欏鸡璺濈锛?    pub similarity_threshold: f32,
    /// 鏈€澶х紦瀛樻潯鐩暟
    pub max_entries: usize,
    /// 榛樿 TTL锛堢锛?    pub default_ttl_secs: u64,
    /// RL 瀛︿範鐜?    pub learning_rate: f32,
    /// RL 鎺㈢储鐜囧垵濮嬪€?    pub initial_epsilon: f32,
    /// RL 鎺㈢储鐜囪“鍑?    pub epsilon_decay: f32,
    /// RL 鏈€灏忔帰绱㈢巼
    pub min_epsilon: f32,
    /// 婊戝姩绐楀彛澶у皬
    pub reward_window: usize,
    /// 璺濈搴﹂噺
    pub metric: DistanceMetric,
}

impl Default for SemanticCacheConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.02,
            max_entries: 1000,
            default_ttl_secs: 300,
            learning_rate: 0.1,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
            min_epsilon: 0.05,
            reward_window: 100,
            metric: DistanceMetric::Cosine,
        }
    }
}

/// 璇箟缂撳瓨 + RL 妫€绱紭鍖栧櫒
pub struct SemanticCacheOptimizer {
    config: SemanticCacheConfig,
    /// 璇箟缂撳瓨: cache_key 鈫?entry
    cache: HashMap<u64, SemanticCacheEntry>,
    /// RL 鐘舵€?    rl_state: RetrievalState,
    /// 绠€鏄撳搱甯岀瀛?    hash_seed: u64,
}

impl SemanticCacheOptimizer {
    pub fn new(config: SemanticCacheConfig) -> Self {
        let ef = 100;
        let nprobe = 8;
        Self {
            config,
            cache: HashMap::new(),
            rl_state: RetrievalState {
                ef_search: ef,
                nprobe,
                reward_history: Vec::new(),
                epsilon: 0.3,
            },
            hash_seed: 42,
        }
    }

    /// 绠€鏄撳悜閲忓搱甯岋紙鐢ㄤ簬鍒嗙粍缂撳瓨妗讹級
    fn hash_vector(&self, v: &[f32]) -> u64 {
        let mut h = self.hash_seed;
        for &x in v.iter().step_by(4) {
            h = h.wrapping_mul(31).wrapping_add(x.to_bits() as u64);
        }
        h
    }

    /// 鏌ユ壘璇箟缂撳瓨锛氳繑鍥炵浉浼兼煡璇㈢殑妫€绱㈢粨鏋滐紙濡傛湁锛?    ///
    /// Proximity 鏍稿績鎬濇兂: 瀵规煡璇㈠悜閲忓仛杩戜技鍖归厤锛屽鐢ㄧ浉浼兼煡璇㈢粨鏋?    pub fn lookup(&mut self, query: &[f32]) -> Option<Vec<(u64, f32)>> {
        let bucket = self.hash_vector(query);
        let entry = self.cache.get_mut(&bucket)?;
        let dist = distance(query, &entry.query_vector, self.config.metric);
        if dist <= entry.similarity_threshold {
            entry.hits += 1;
            // 鑷€傚簲璋冩暣闃堝€? 鍛戒腑瓒婂锛岄槇鍊艰秺瀹芥澗锛堟洿鏄撳懡涓級
            entry.similarity_threshold = (entry.similarity_threshold * 1.001).min(0.1);
            Some(entry.results.clone())
        } else {
            None
        }
    }

    /// 鎻掑叆璇箟缂撳瓨
    pub fn insert(&mut self, query: &[f32], results: Vec<(u64, f32)>) {
        let bucket = self.hash_vector(query);
        // 椹遍€愮瓥鐣? LRU + 璇箟灞€閮ㄦ€?        if self.cache.len() >= self.config.max_entries {
            self.evict();
        }
        self.cache.insert(bucket, SemanticCacheEntry {
            query_vector: query.to_vec(),
            results,
            created_at: Instant::now(),
            hits: 0,
            similarity_threshold: self.config.similarity_threshold,
            vcache_accepts: 0,
            vcache_rejects: 0,
        });
    }

    /// LRU 椹遍€?    fn evict(&mut self) {
        if self.cache.is_empty() { return; }
        // 鎵惧埌 hits 鏈€灏戜笖鏈€鏃╃殑鏉＄洰
        let mut worst_key = 0u64;
        let mut worst_score = f32::MAX;
        for (&key, entry) in &self.cache {
            let score = entry.hits as f32 / entry.created_at.elapsed().as_secs_f32().max(0.001);
            if score < worst_score {
                worst_score = score;
                worst_key = key;
            }
        }
        self.cache.remove(&worst_key);
    }

    // 鈹€鈹€鈹€ RL 妫€绱紭鍖栧櫒 (R3 / NeurIPS 2025) 鈹€鈹€鈹€

    /// 鑾峰彇 RL 浼樺寲鍚庣殑妫€绱㈠弬鏁?    pub fn get_retrieval_params(&self) -> (usize, usize) {
        (self.rl_state.ef_search, self.rl_state.nprobe)
    }

    /// 鏍规嵁妫€绱㈡晥鏋滃弽棣堟洿鏂?RL 鐘舵€?    ///
    /// reward: 妫€绱㈣川閲忚瘎鍒嗭紙0.0~1.0锛夛紝缁煎悎鍙洖鐜囧拰寤惰繜
    pub fn update_retrieval_reward(&mut self, reward: f32) {
        self.rl_state.reward_history.push(reward);

        // 淇濇寔婊戝姩绐楀彛澶у皬
        if self.rl_state.reward_history.len() > self.config.reward_window {
            self.rl_state.reward_history.remove(0);
        }

        // 閫夋嫨鍔ㄤ綔 (epsilon-greedy)
        let action = if rand_epsilon(self.rl_state.epsilon) {
            // 闅忔満鎺㈢储
            match (self.rl_state.reward_history.len() % 3) {
                0 => RetrievalAction::Increase,
                1 => RetrievalAction::Decrease,
                _ => RetrievalAction::Hold,
            }
        } else {
            // 鍒╃敤: 鍩轰簬鏈€杩戝鍔辫秼鍔?            let recent = &self.rl_state.reward_history[self.rl_state.reward_history.len().saturating_sub(10)..];
            let avg = recent.iter().sum::<f32>() / recent.len() as f32;
            if avg < 0.7 {
                RetrievalAction::Increase // 璐ㄩ噺涓嶅锛屽澶у弬鏁?            } else if avg > 0.9 {
                RetrievalAction::Decrease // 璐ㄩ噺瓒冲锛屽噺灏忓弬鏁版彁閫?            } else {
                RetrievalAction::Hold
            }
        };

        // 鎵ц鍔ㄤ綔
        let lr = self.config.learning_rate;
        match action {
            RetrievalAction::Increase => {
                self.rl_state.ef_search = ((self.rl_state.ef_search as f32 * (1.0 + lr)) as usize).min(500);
                self.rl_state.nprobe = ((self.rl_state.nprobe as f32 * (1.0 + lr)) as usize).min(64);
            }
            RetrievalAction::Decrease => {
                self.rl_state.ef_search = ((self.rl_state.ef_search as f32 * (1.0 - lr * 0.5)) as usize).max(10);
                self.rl_state.nprobe = ((self.rl_state.nprobe as f32 * (1.0 - lr * 0.5)) as usize).max(1);
            }
            RetrievalAction::Hold => {}
        }

        // 琛板噺鎺㈢储鐜?        self.rl_state.epsilon = (self.rl_state.epsilon * self.config.epsilon_decay)
            .max(self.config.min_epsilon);
    }

    /// 缂撳瓨缁熻
    pub fn stats(&self) -> SemanticCacheStats {
        let total_hits: u64 = self.cache.values().map(|e| e.hits).sum();
        let total_entries = self.cache.len();
        SemanticCacheStats {
            total_entries,
            total_hits,
            ef_search: self.rl_state.ef_search,
            nprobe: self.rl_state.nprobe,
            epsilon: self.rl_state.epsilon,
            avg_reward: if self.rl_state.reward_history.is_empty() {
                0.0
            } else {
                self.rl_state.reward_history.iter().sum::<f32>() / self.rl_state.reward_history.len() as f32
            },
        }
    }
}

/// 璇箟缂撳瓨缁熻
#[derive(Debug, Clone)]
pub struct SemanticCacheStats {
    pub total_entries: usize,
    pub total_hits: u64,
    pub ef_search: usize,
    pub nprobe: usize,
    pub epsilon: f32,
    pub avg_reward: f32,
}

/// 绠€鏄?epsilon-greedy 闅忔満鍐崇瓥锛堜笉渚濊禆澶栭儴 rand 搴擄級
fn rand_epsilon(epsilon: f32) -> bool {
    // 浣跨敤绠€鏄撶嚎鎬у悓浣欐硶
    static mut SEED: u64 = 12345;
    unsafe {
        SEED = SEED.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let normalized = ((SEED >> 33) as f32) / (1u64 << 31) as f32;
        normalized < epsilon
    }
}
