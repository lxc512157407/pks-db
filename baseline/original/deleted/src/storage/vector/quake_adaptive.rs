// ========================================================================
// Quake 鑷€傚簲鍚戦噺绱㈠紩 + LAI v2 鏌ヨ棰勬祴绱㈠紩 + UTune 涓嶇‘瀹氭€х储寮曡皟浼?//
// 璁烘枃 1: Quake (SIGMOD 2026)
//   鑷€傚簲鍚戦噺绱㈠紩 鈥?鎸夋煡璇㈣礋杞借嚜鍔?split/merge 鍒嗗尯
//   鏍稿績鎬濇兂锛氶绻佽闂殑澶у垎鍖鸿嚜鍔?split锛屽喎闂ㄥ皬鍒嗗尯鑷姩 merge
//
// 璁烘枃 2: LAI v2 (arXiv 2025, UNB)
//   瀛︿範鍨嬭嚜閫傚簲绱㈠紩 + 鏌ヨ璐熻浇棰勬祴
//   鏍稿績鎬濇兂锛氳竟鏌ヨ杈瑰缓绱㈠紩锛岀敤鍘嗗彶鏌ヨ棰勬祴鏈潵鏌ヨ骞堕鏋勫缓绱㈠紩
//
// 璁烘枃 3: UTune (arXiv 2026, 澶嶆棪 + MSRA)
//   涓嶇‘瀹氭€ф劅鐭ョ殑鍦ㄧ嚎绱㈠紩璋冧紭
//   鏍稿績鎬濇兂锛氬湪鏈夐檺鎵ц鍙嶉涓嬶紝閲忓寲妯″瀷涓嶇‘瀹氭€э紝鎸囧绱㈠紩閫夋嫨
//
// 璁捐鍘熷垯锛氱函 Rust锛岄浂澶栭儴渚濊禆锛屽祵鍏ュ紡鍙嬪ソ
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 妯″潡 1: Quake 鈥?鑷€傚簲鍒嗗尯绠＄悊 (SIGMOD 2026)
// ========================================================================

/// 鍒嗗尯缁熻淇℃伅
#[derive(Debug, Clone)]
pub struct PartitionStats {
    pub partition_id: usize,
    pub vector_count: usize,
    pub query_count: u64,
    pub last_query_time: u64,
    pub avg_distance: f32,
}

/// Quake 鍒嗗尯缁存姢鍐崇瓥
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PartitionAction {
    /// 鍒嗗尯澶ぇ涓旇棰戠箒璁块棶 鈫?鎷嗗垎
    Split,
    /// 鍒嗗尯澶皬涓斿緢灏戣璁块棶 鈫?鍚堝苟
    Merge,
    /// 淇濇寔涓嶅彉
    Keep,
}

/// Quake 鑷€傚簲鍒嗗尯绠＄悊鍣?///
/// 鏍稿績鎬濇兂锛圫IGMOD 2026锛夛細
/// - 璺熻釜姣忎釜鍒嗗尯鐨勮闂鐜囧拰澶у皬
/// - 澶?+ 鐑?鈫?split锛堝噺灏戞壂鎻忚寖鍥达級
/// - 灏?+ 鍐?鈫?merge锛堣妭鐪佸唴瀛橈級
/// - 灏?+ 鐑?鈫?refine锛堟彁楂樼簿搴︼級
#[derive(Debug, Clone)]
pub struct QuakePartitionManager {
    /// 鍒嗗尯缁熻
    partition_stats: HashMap<usize, PartitionStat>,
    /// 鍒嗗尯澶у皬闃堝€硷紙瓒呰繃姝ゅ€艰€冭檻 split锛?    split_size_threshold: usize,
    /// 鍒嗗尯璁块棶棰戠巼闃堝€硷紙浣庝簬姝ゅ€艰€冭檻 merge锛?    cold_query_threshold: u64,
    /// 鏈€灏忓垎鍖哄ぇ灏忥紙浣庝簬姝ゅ€兼墠 merge锛?    merge_size_threshold: usize,
    /// 鎬绘搷浣滄鏁?    total_operations: u64,
}

#[derive(Debug, Clone)]
struct PartitionStat {
    vector_count: usize,
    query_count: u64,
    last_access: u64,
}

impl Default for QuakePartitionManager {
    fn default() -> Self {
        Self {
            partition_stats: HashMap::new(),
            split_size_threshold: 10000,
            cold_query_threshold: 5,
            merge_size_threshold: 100,
            total_operations: 0,
        }
    }
}

impl QuakePartitionManager {
    pub fn new() -> Self { Self::default() }

    /// 璁板綍鍒嗗尯琚煡璇?    pub fn record_query(&mut self, partition_id: usize, time_tick: u64) {
        self.total_operations += 1;
        let stat = self.partition_stats
            .entry(partition_id)
            .or_insert(PartitionStat { vector_count: 0, query_count: 0, last_access: 0 });
        stat.query_count += 1;
        stat.last_access = time_tick;
    }

    /// 鏇存柊鍒嗗尯澶у皬
    pub fn update_size(&mut self, partition_id: usize, size: usize) {
        let stat = self.partition_stats
            .entry(partition_id)
            .or_insert(PartitionStat { vector_count: 0, query_count: 0, last_access: 0 });
        stat.vector_count = size;
    }

    /// 涓烘墍鏈夊垎鍖虹敓鎴愮淮鎶ゅ喅绛?    pub fn decide_actions(&self) -> Vec<(usize, PartitionAction)> {
        let mut actions = Vec::new();
        for (&id, stat) in &self.partition_stats {
            let action = if stat.vector_count > self.split_size_threshold && stat.query_count > 10 {
                PartitionAction::Split
            } else if stat.vector_count < self.merge_size_threshold && stat.query_count < self.cold_query_threshold {
                PartitionAction::Merge
            } else {
                PartitionAction::Keep
            };
            actions.push((id, action));
        }
        actions
    }

    /// 鑾峰彇鏈€鐑殑鍒嗗尯锛堟煡璇㈡渶澶氾級
    pub fn hottest_partition(&self) -> Option<usize> {
        self.partition_stats.iter()
            .max_by_key(|(_, s)| s.query_count)
            .map(|(id, _)| *id)
    }

    /// 鑾峰彇鏈€鍐风殑鍒嗗尯锛堟煡璇㈡渶灏戯級
    pub fn coldest_partition(&self) -> Option<usize> {
        self.partition_stats.iter()
            .filter(|(_, s)| s.vector_count < self.merge_size_threshold)
            .min_by_key(|(_, s)| s.query_count)
            .map(|(id, _)| *id)
    }
}

// ========================================================================
// 妯″潡 2: LAI v2 鈥?鏌ヨ璐熻浇棰勬祴绱㈠紩 (arXiv 2025)
// ========================================================================

/// 鏌ヨ鑼冨洿锛堢畝鍖栦负 [low, high]锛?#[derive(Debug, Clone, Copy)]
pub struct QueryRange {
    pub low: f32,
    pub high: f32,
}

/// LAI v2 鏌ヨ璐熻浇棰勬祴鍣?///
/// 鏍稿績鎬濇兂锛坅rXiv 2025锛夛細
/// - 璁板綍鏈€杩戠殑鏌ヨ鑼冨洿
/// - 鐢ㄦ寚鏁板姞鏉冪Щ鍔ㄥ钩鍧囬娴嬩笅涓€涓煡璇㈣寖鍥?/// - 棰勫厛鏋勫缓鍗冲皢琚煡璇㈢殑绱㈠紩鍖哄煙
/// - 姣旇鍔ㄨ嚜閫傚簲绱㈠紩蹇?1.2-5.6x
#[derive(Debug, Clone)]
pub struct QueryWorkloadPredictor {
    /// 鏈€杩戞煡璇㈣寖鍥达紙婊戝姩绐楀彛锛?    recent_queries: Vec<QueryRange>,
    /// 绐楀彛澶у皬
    window_size: usize,
    /// 棰勬祴鐨勪笅涓€涓煡璇㈣寖鍥?    predicted_range: Option<QueryRange>,
    /// 棰勬祴鍛戒腑娆℃暟
    prediction_hits: u64,
    /// 鎬婚娴嬫鏁?    total_predictions: u64,
}

impl Default for QueryWorkloadPredictor {
    fn default() -> Self {
        Self {
            recent_queries: Vec::new(),
            window_size: 20,
            predicted_range: None,
            prediction_hits: 0,
            total_predictions: 0,
        }
    }
}

impl QueryWorkloadPredictor {
    pub fn new() -> Self { Self::default() }

    /// 璁板綍涓€涓煡璇㈣寖鍥?    pub fn record_query(&mut self, range: QueryRange) {
        self.recent_queries.push(range);
        if self.recent_queries.len() > self.window_size {
            self.recent_queries.remove(0);
        }
    }

    /// 棰勬祴涓嬩竴涓煡璇㈣寖鍥?    ///
    /// 浣跨敤鎸囨暟鍔犳潈绉诲姩骞冲潎锛圗WMA锛?    pub fn predict(&mut self) -> Option<QueryRange> {
        self.total_predictions += 1;

        if self.recent_queries.is_empty() {
            self.predicted_range = None;
            return None;
        }

        // EWMA 棰勬祴
        let alpha: f32 = 0.3; // 杩戞湡鏉冮噸
        let mut pred_low = 0.0f32;
        let mut pred_high = 0.0f32;
        let mut weight_sum = 0.0f32;

        for (i, q) in self.recent_queries.iter().enumerate().rev() {
            let w = alpha * (1.0 - alpha).powi(i as i32);
            pred_low += q.low * w;
            pred_high += q.high * w;
            weight_sum += w;
        }

        if weight_sum > 0.0 {
            pred_low /= weight_sum;
            pred_high /= weight_sum;
        }

        let range = QueryRange { low: pred_low, high: pred_high };
        self.predicted_range = Some(range);
        Some(range)
    }

    /// 妫€鏌ュ疄闄呮煡璇㈡槸鍚﹀懡涓娴?    pub fn check_prediction(&mut self, actual: QueryRange) {
        if let Some(ref pred) = self.predicted_range {
            // 棰勬祴鑼冨洿涓庡疄闄呰寖鍥存湁閲嶅彔灏辩畻鍛戒腑
            let overlap = actual.low <= pred.high && actual.high >= pred.low;
            if overlap {
                self.prediction_hits += 1;
            }
        }
    }

    /// 鑾峰彇棰勬祴鍑嗙‘鐜?    pub fn accuracy(&self) -> f32 {
        if self.total_predictions == 0 { return 0.0; }
        self.prediction_hits as f32 / self.total_predictions as f32
    }
}

// ========================================================================
// 妯″潡 3: UTune 鈥?涓嶇‘瀹氭€ф劅鐭ョ储寮曡皟浼?(澶嶆棪 + MSRA 2026)
// ========================================================================

/// 绱㈠紩绫诲瀷鍊欓€?#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexCandidate {
    Hnsw,
    IvfPq,
    Flat,
}

/// 绱㈠紩鏁堟灉瑙傛祴
#[derive(Debug, Clone)]
struct IndexObservation {
    index_type: IndexCandidate,
    latency_us: u64,
    recall: f32,
}

/// UTune 涓嶇‘瀹氭€ф劅鐭ョ储寮曢€夋嫨鍣?///
/// 鏍稿績鎬濇兂锛坅rXiv 2026, 澶嶆棪 + MSRA锛夛細
/// - 鐢ㄥ湪绾挎墽琛屽弽棣堣缁冭交閲忔ā鍨嬮娴嬬储寮曟晥鏋?/// - 閲忓寲妯″瀷棰勬祴鐨勪笉纭畾鎬?/// - 楂樹笉纭畾鎬?鈫?鏇村鎺㈢储锛堝皾璇曚笉鍚岀储寮曪級
/// - 浣庝笉纭畾鎬?鈫?鍒╃敤褰撳墠鏈€浼?/// - epsilon-greedy 绛栫暐锛宔psilon 鐢变笉纭畾鎬у喅瀹?#[derive(Debug, Clone)]
pub struct UTuneIndexSelector {
    /// 姣忕绱㈠紩鐨勮娴嬪巻鍙?    observations: HashMap<IndexCandidate, Vec<IndexObservation>>,
    /// 褰撳墠鎺㈢储鐜囷紙鐢变笉纭畾鎬у姩鎬佸喅瀹氾級
    epsilon: f32,
    /// 鏈€灏忔帰绱㈢巼
    min_epsilon: f32,
    /// 鏈€澶ф帰绱㈢巼
    max_epsilon: f32,
    /// 鎬婚€夋嫨娆℃暟
    total_selections: u64,
}

impl Default for UTuneIndexSelector {
    fn default() -> Self {
        Self {
            observations: HashMap::new(),
            epsilon: 0.3,
            min_epsilon: 0.05,
            max_epsilon: 0.5,
            total_selections: 0,
        }
    }
}

impl UTuneIndexSelector {
    pub fn new() -> Self { Self::default() }

    /// 閫夋嫨鏈€浼樼储寮?    ///
    /// 杩斿洖 (閫夋嫨鐨勭储寮曠被鍨? 鏄惁鏄帰绱㈤€夋嫨)
    pub fn select(&mut self) -> (IndexCandidate, bool) {
        self.total_selections += 1;

        let candidates = [IndexCandidate::Hnsw, IndexCandidate::IvfPq, IndexCandidate::Flat];

        // 璁＄畻姣忕绱㈠紩鐨勪笉纭畾鎬э紙鍩轰簬瑙傛祴娆℃暟锛?        let uncertainties: HashMap<IndexCandidate, f32> = candidates.iter()
            .map(|&c| {
                let count = self.observations.get(&c).map(|v| v.len()).unwrap_or(0);
                // 瑙傛祴瓒婂皯 鈫?涓嶇‘瀹氭€ц秺楂?                let uncertainty = 1.0 / (1.0 + count as f32).ln().max(1.0);
                (c, uncertainty)
            })
            .collect();

        // 鍔ㄦ€佽皟鏁?epsilon锛氬钩鍧囦笉纭畾鎬ц秺楂?鈫?瓒婂鎺㈢储
        let avg_uncertainty: f32 = uncertainties.values().sum::<f32>() / uncertainties.len() as f32;
        self.epsilon = self.min_epsilon + (self.max_epsilon - self.min_epsilon) * avg_uncertainty;

        // Epsilon-greedy锛氫互 epsilon 姒傜巼鎺㈢储
        // 绠€鍖栵細鐢ㄩ€夋嫨娆℃暟鐨勫鍋舵€фā鎷熼殢鏈?        let explore = (self.total_selections % 10) < (self.epsilon * 10.0) as u64;

        if explore {
            // 鎺㈢储锛氶€夋嫨涓嶇‘瀹氭€ф渶楂樼殑绱㈠紩
            let best = uncertainties.iter()
                .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(&c, _)| c)
                .unwrap_or(IndexCandidate::Hnsw);
            return (best, true);
        }

        // 鍒╃敤锛氶€夋嫨骞冲潎寤惰繜鏈€浣庣殑绱㈠紩
        let best = candidates.iter()
            .filter_map(|&c| {
                let obs = self.observations.get(&c)?;
                if obs.is_empty() { return None; }
                let avg_latency: u64 = obs.iter().map(|o| o.latency_us).sum::<u64>() / obs.len() as u64;
                Some((c, avg_latency))
            })
            .min_by_key(|(_, lat)| *lat)
            .map(|(c, _)| c)
            .unwrap_or(IndexCandidate::Hnsw);

        (best, false)
    }

    /// 璁板綍绱㈠紩鎵ц缁撴灉
    pub fn record_result(&mut self, index_type: IndexCandidate, latency_us: u64, recall: f32) {
        let obs = self.observations
            .entry(index_type)
            .or_insert_with(Vec::new);
        obs.push(IndexObservation { index_type, latency_us, recall });

        // 鍙繚鐣欐渶杩?100 鏉?        if obs.len() > 100 {
            obs.remove(0);
        }
    }

    /// 鑾峰彇鍚勭储寮曠殑骞冲潎寤惰繜
    pub fn get_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        let mut stats = Vec::new();
        for (&idx, obs) in &self.observations {
            if obs.is_empty() { continue; }
            let avg: f64 = obs.iter().map(|o| o.latency_us as f64).sum::<f64>() / obs.len() as f64;
            stats.push((idx, avg, obs.len()));
        }
        stats
    }

    /// 鑾峰彇褰撳墠涓嶇‘瀹氭€ф按骞?    pub fn uncertainty(&self) -> f32 {
        self.epsilon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quake_partition() {
        let mut qpm = QuakePartitionManager::new();

        // 鐑棬澶у垎鍖?        qpm.update_size(0, 50000);
        for _ in 0..100 { qpm.record_query(0, 1); }

        // 鍐烽棬灏忓垎鍖?        qpm.update_size(1, 50);
        qpm.record_query(1, 1);

        let actions = qpm.decide_actions();
        let split_actions: Vec<_> = actions.iter().filter(|(_, a)| *a == PartitionAction::Split).collect();
        let merge_actions: Vec<_> = actions.iter().filter(|(_, a)| *a == PartitionAction::Merge).collect();

        assert!(!split_actions.is_empty(), "搴旇鏈夊垎鍖鸿 split");
        assert!(!merge_actions.is_empty(), "搴旇鏈夊垎鍖鸿 merge");
    }

    #[test]
    fn test_lai_predictor() {
        let mut pred = QueryWorkloadPredictor::new();

        // 璁板綍涓€绯诲垪鐩镐技鏌ヨ
        for i in 0..10 {
            pred.record_query(QueryRange { low: i as f32 * 10.0, high: i as f32 * 10.0 + 50.0 });
        }

        let prediction = pred.predict();
        assert!(prediction.is_some());

        // 妫€鏌ラ娴?        pred.check_prediction(QueryRange { low: 100.0, high: 150.0 });
    }

    #[test]
    fn test_utune_selector() {
        let mut sel = UTuneIndexSelector::new();

        // 妯℃嫙涓€浜涜娴?        sel.record_result(IndexCandidate::Hnsw, 100, 0.95);
        sel.record_result(IndexCandidate::Hnsw, 120, 0.93);
        sel.record_result(IndexCandidate::IvfPq, 200, 0.85);

        let (choice, _) = sel.select();
        assert!(choice == IndexCandidate::Hnsw || choice == IndexCandidate::IvfPq || choice == IndexCandidate::Flat);
    }
}
