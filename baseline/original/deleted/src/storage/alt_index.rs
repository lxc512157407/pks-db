/// ALT-Index 鈥?鑷€傚簲瀛︿範鍨嬫贩鍚堢储寮?///
/// 鍩轰簬 ICDE'25 "ALT-Index: A Hybrid Learned Index with Adaptive
/// Radix Tree" (Yuxin Yang et al., 鍗庝腑绉戞妧澶у)
///
/// 鏍稿績鏋舵瀯锛?///   涓婂眰锛氬涔犲瀷绱㈠紩锛堝垎娈电嚎鎬фā鍨嬶紝GPL 鍒嗗壊绠楁硶锛?///   涓嬪眰锛欰RT锛堣嚜閫傚簲鍩烘暟鏍戯紝澶勭悊瀛︿範璇樊鍖哄煙锛?///   鎸囬拡缂撳啿鍖猴細娑堥櫎鍐椾綑閬嶅巻
///
/// 浼樺娍锛?///   - 瀛︿範鍨嬬储寮曞揩閫熷畾浣嶅ぇ鑷翠綅缃?///   - ART 绮剧‘澶勭悊棰勬祴璇樊鍖哄煙
///   - GPL 鍒嗗壊绠楁硶鑷姩瀵绘壘鏈€浼樺垎娈电偣
///   - 鏀寔鍔ㄦ€佹彃鍏?鍒犻櫎

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ========================================================================
// 鍒嗘绾挎€фā鍨?(GPL 鈥?Greedy Piecewise Linear)
// ========================================================================

/// 鍗曚釜绾挎€ф锛歽 = slope * x + intercept
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinearSegment {
    /// 娈佃捣濮嬮敭
    pub start_key: i64,
    /// 娈电粨鏉熼敭
    pub end_key: i64,
    /// 鏂滅巼
    pub slope: f64,
    /// 鎴窛
    pub intercept: f64,
    /// 棰勬祴浣嶇疆鍋忕Щ鑼冨洿锛堟渶澶ц宸級
    pub max_error: usize,
}

impl LinearSegment {
    /// 棰勬祴閿搴旂殑浣嶇疆
    pub fn predict(&self, key: i64) -> usize {
        let pos = self.slope * (key - self.start_key) as f64 + self.intercept;
        pos.max(0.0) as usize
    }

    /// 鏋勫缓缁忚繃 (start_key, start_pos) 鍜?(end_key, end_pos) 鐨勭嚎鎬ф
    pub fn from_two_points(
        start_key: i64,
        start_pos: usize,
        end_key: i64,
        end_pos: usize,
    ) -> Self {
        let key_range = (end_key - start_key) as f64;
        let slope = if key_range > 0.0 {
            (end_pos as f64 - start_pos as f64) / key_range
        } else {
            0.0
        };
        let intercept = start_pos as f64;
        LinearSegment {
            start_key,
            end_key,
            slope,
            intercept,
            max_error: 0,
        }
    }
}

/// GPL 鍒嗗壊绠楁硶 鈥?璐績鍒嗘绾挎€у垎鍓?pub fn gpl_segment(data: &[(i64, usize)], max_error: usize) -> Vec<LinearSegment> {
    if data.is_empty() {
        return vec![];
    }
    if data.len() == 1 {
        return vec![LinearSegment {
            start_key: data[0].0,
            end_key: data[0].0,
            slope: 0.0,
            intercept: data[0].1 as f64,
            max_error: 0,
        }];
    }

    let mut segments = Vec::new();
    let mut seg_start = 0;

    while seg_start < data.len() {
        let mut best_end = seg_start + 1;

        // 璐績鎵╁睍锛氬敖鍙兘寤堕暱褰撳墠娈碉紝淇濇寔璇樊鍦ㄩ槇鍊煎唴
        for seg_end in (seg_start + 1)..data.len() {
            let (_start_key, _start_pos) = data[seg_start];

            // 鏈€灏忎簩涔樻嫙鍚堝綋鍓嶈寖鍥?            let n = (seg_end - seg_start + 1) as f64;
            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            let mut sum_xx = 0.0_f64;
            let mut sum_xy = 0.0_f64;
            for i in seg_start..=seg_end {
                let x = data[i].0 as f64;
                let y = data[i].1 as f64;
                sum_x += x;
                sum_y += y;
                sum_xx += x * x;
                sum_xy += x * y;
            }
            let denom = n * sum_xx - sum_x * sum_x;
            let (slope, intercept) = if denom.abs() > 1e-10 {
                let s = (n * sum_xy - sum_x * sum_y) / denom;
                let ic = (sum_y - s * sum_x) / n;
                (s, ic)
            } else {
                (0.0, sum_y / n)
            };

            // 璁＄畻娈靛唴鏈€澶ц宸?            let mut error_ok = true;
            let mut actual_max_error = 0usize;
            for i in seg_start..=seg_end {
                let predicted = slope * data[i].0 as f64 + intercept;
                let err = (predicted.round() as isize - data[i].1 as isize).unsigned_abs();
                if err > max_error {
                    error_ok = false;
                    break;
                }
                actual_max_error = actual_max_error.max(err);
            }

            if !error_ok {
                break;
            }
            best_end = seg_end + 1;
            let _ = actual_max_error;
        }

        let final_end = best_end.min(data.len());
        let (start_key, _start_pos) = data[seg_start];
        let (end_key, _end_pos) = data[final_end - 1];

        // 瀵规渶缁堣寖鍥撮噸鏂版嫙鍚?        let n = (final_end - seg_start) as f64;
        let mut sum_x = 0.0_f64;
        let mut sum_y = 0.0_f64;
        let mut sum_xx = 0.0_f64;
        let mut sum_xy = 0.0_f64;
        for i in seg_start..final_end {
            let x = data[i].0 as f64;
            let y = data[i].1 as f64;
            sum_x += x;
            sum_y += y;
            sum_xx += x * x;
            sum_xy += x * y;
        }
        let denom = n * sum_xx - sum_x * sum_x;
        let (slope, intercept) = if denom.abs() > 1e-10 {
            let s = (n * sum_xy - sum_x * sum_y) / denom;
            let ic = (sum_y - s * sum_x) / n;
            (s, ic)
        } else {
            (0.0, sum_y / n)
        };

        // 閲嶆柊璁＄畻瀹為檯鏈€澶ц宸?        let mut actual_max_error = 0usize;
        for i in seg_start..final_end {
            let predicted = slope * data[i].0 as f64 + intercept;
            let err = (predicted.round() as isize - data[i].1 as isize).unsigned_abs();
            actual_max_error = actual_max_error.max(err);
        }

        segments.push(LinearSegment {
            start_key,
            end_key,
            slope,
            intercept,
            max_error: actual_max_error,
        });

        seg_start = final_end;
    }

    segments
}

// ========================================================================
// ART (Adaptive Radix Tree) 鈥?鑷€傚簲鍩烘暟鏍?// ========================================================================

/// ART 鑺傜偣 鈥?绠€鍖栧疄鐜?#[derive(Debug, Clone)]
enum ArtNode {
    /// 绌鸿妭鐐?    Empty,
    /// 鍙跺瓙鑺傜偣
    Leaf { key: i64, value: usize },
    /// 鍐呴儴鑺傜偣
    Inner {
        children: BTreeMap<u8, Box<ArtNode>>,
    },
}

impl ArtNode {
    fn new() -> Self {
        ArtNode::Empty
    }

    fn insert(&mut self, key: i64, value: usize, depth: usize) {
        if depth >= 8 {
            // 閿凡瀹屽叏娑堣€楋紙鎵€鏈?8 瀛楄妭閮界浉鍚岋級锛岀洿鎺ュ瓨鍌ㄤ负鍙跺瓙
            *self = ArtNode::Leaf { key, value };
            return;
        }
        let key_bytes = key.to_be_bytes();
        match self {
            ArtNode::Empty => {
                *self = ArtNode::Leaf { key, value };
            }
            ArtNode::Leaf {
                key: leaf_key,
                value: leaf_value,
            } => {
                if *leaf_key == key {
                    *leaf_value = value;
                    return;
                }
                // 鍒嗚鍙跺瓙涓哄唴閮ㄨ妭鐐?                let old_key = *leaf_key;
                let old_value = *leaf_value;
                let _old_byte = old_key.to_be_bytes()[depth];
                let _new_byte = key_bytes[depth];

                let mut inner = ArtNode::Inner {
                    children: BTreeMap::new(),
                };
                // 閫掑綊鎻掑叆涓や釜閿紙depth+1 浠ュ鐞嗗叡浜墠缂€锛?                inner.insert(old_key, old_value, depth + 1);
                inner.insert(key, value, depth + 1);
                *self = inner;
            }
            ArtNode::Inner { children } => {
                let byte = key_bytes[depth];
                if let Some(child) = children.get_mut(&byte) {
                    child.insert(key, value, depth + 1);
                } else {
                    children.insert(
                        byte,
                        Box::new(ArtNode::Leaf { key, value }),
                    );
                }
            }
        }
    }

    fn lookup(&self, key: i64, depth: usize) -> Option<usize> {
        if depth >= 8 {
            // 娣卞害鑰楀敖锛屾鏌ュ彾瀛?            return match self {
                ArtNode::Leaf { key: lk, value } if *lk == key => Some(*value),
                _ => None,
            };
        }
        let key_bytes = key.to_be_bytes();
        match self {
            ArtNode::Empty => None,
            ArtNode::Leaf {
                key: leaf_key,
                value,
            } => {
                if *leaf_key == key {
                    Some(*value)
                } else {
                    None
                }
            }
            ArtNode::Inner { children } => {
                let byte = key_bytes[depth];
                children.get(&byte)?.lookup(key, depth + 1)
            }
        }
    }
}

// ========================================================================
// ALT-Index 鈥?娣峰悎绱㈠紩
// ========================================================================

/// ALT-Index 閰嶇疆
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexConfig {
    /// GPL 鍒嗗壊鏈€澶у厑璁歌宸?    pub max_error: usize,
    /// 鏄惁鍦ㄦ煡鎵炬椂浣跨敤 ART 鍥為€€
    pub use_art_fallback: bool,
}

impl Default for AltIndexConfig {
    fn default() -> Self {
        AltIndexConfig {
            max_error: 8,
            use_art_fallback: true,
        }
    }
}

/// ALT-Index 鈥?涓ゅ眰娣峰悎瀛︿範鍨嬬储寮?pub struct AltIndex {
    /// GPL 鍒嗗壊寰楀埌鐨勭嚎鎬ф
    segments: Vec<LinearSegment>,
    /// ART 灞傦細瀛樺偍棰勬祴璇樊鍖哄煙鐨勭簿纭槧灏?    art: ArtNode,
    /// 鍘熷鏁版嵁锛堟帓搴忓悗鐨勯敭鍊煎锛?    data: BTreeMap<i64, usize>,
    /// 閰嶇疆
    config: AltIndexConfig,
    /// 鏄惁闇€瑕侀噸寤虹储寮?    dirty: bool,
    /// 缁熻锛氬涔犲瀷绱㈠紩鍛戒腑娆℃暟
    learned_hits: u64,
    /// 缁熻锛欰RT 鍥為€€娆℃暟
    art_hits: u64,
}

impl AltIndex {
    pub fn new(config: AltIndexConfig) -> Self {
        AltIndex {
            segments: Vec::new(),
            art: ArtNode::new(),
            data: BTreeMap::new(),
            config,
            dirty: false,
            learned_hits: 0,
            art_hits: 0,
        }
    }

    /// 鎻掑叆閿€煎
    pub fn insert(&mut self, key: i64, value: usize) {
        self.data.insert(key, value);
        self.dirty = true;
    }

    /// 鎵归噺鏋勫缓绱㈠紩
    pub fn build(&mut self) {
        if self.data.is_empty() {
            self.segments.clear();
            self.art = ArtNode::new();
            self.dirty = false;
            return;
        }

        // 鍑嗗鎺掑簭鏁版嵁
        let sorted: Vec<(i64, usize)> = self.data.iter().map(|(&k, &v)| (k, v)).collect();

        // GPL 鍒嗗壊
        self.segments = gpl_segment(&sorted, self.config.max_error);

        // 鏋勫缓 ART锛氬瓨鍌ㄥ涔犲瀷绱㈠紩棰勬祴鏈夎宸殑閿€煎
        self.art = ArtNode::new();
        for seg in &self.segments {
            for (&k, &v) in self.data.range(seg.start_key..=seg.end_key) {
                let predicted = seg.predict(k);
                if predicted != v {
                    self.art.insert(k, v, 0);
                }
            }
        }

        self.dirty = false;
    }

    /// 绮剧‘鏌ユ壘锛氬厛鏌ュ涔犲瀷绱㈠紩锛岃宸椂鍥為€€鍒?ART
    pub fn lookup(&mut self, key: i64) -> Option<usize> {
        if self.dirty {
            self.build();
        }

        // 1. 灏濊瘯瀛︿範鍨嬬储寮?        for seg in &self.segments {
            if key >= seg.start_key && key <= seg.end_key {
                let predicted = seg.predict(key);
                if let Some(&actual) = self.data.get(&key) {
                    if predicted == actual {
                        self.learned_hits += 1;
                        return Some(actual);
                    }
                }
                break;
            }
        }

        // 2. ART 鍥為€€
        if self.config.use_art_fallback {
            if let Some(value) = self.art.lookup(key, 0) {
                self.art_hits += 1;
                return Some(value);
            }
        }

        // 3. 鐩存帴鏌ユ暟鎹?        self.data.get(&key).copied()
    }

    /// 鑼冨洿鏌ヨ
    pub fn range_query(&mut self, start: i64, end: i64) -> Vec<(i64, usize)> {
        if self.dirty {
            self.build();
        }
        self.data
            .range(start..=end)
            .map(|(&k, &v)| (k, v))
            .collect()
    }

    /// 鑾峰彇鍒嗘淇℃伅
    pub fn segments(&self) -> &[LinearSegment] {
        &self.segments
    }

    /// 鑾峰彇缁熻淇℃伅
    pub fn stats(&self) -> AltIndexStats {
        let total = self.learned_hits + self.art_hits;
        AltIndexStats {
            num_segments: self.segments.len(),
            num_keys: self.data.len(),
            learned_hits: self.learned_hits,
            art_hits: self.art_hits,
            learned_ratio: if total > 0 {
                self.learned_hits as f64 / total as f64
            } else {
                0.0
            },
        }
    }

    /// 鍒犻櫎閿?    pub fn remove(&mut self, key: i64) -> bool {
        if self.data.remove(&key).is_some() {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// 閿暟閲?    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// 鏄惁涓虹┖
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

/// ALT-Index 缁熻淇℃伅
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexStats {
    pub num_segments: usize,
    pub num_keys: usize,
    pub learned_hits: u64,
    pub art_hits: u64,
    pub learned_ratio: f64,
}

// ========================================================================
// ALT-Index 绠＄悊鍣紙鍏ㄥ眬锛?// ========================================================================

/// 鍏ㄥ眬 ALT-Index 绠＄悊鍣?pub struct AltIndexManager {
    indexes: std::collections::HashMap<String, AltIndex>,
}

impl AltIndexManager {
    pub fn new() -> Self {
        AltIndexManager {
            indexes: std::collections::HashMap::new(),
        }
    }

    /// 鑾峰彇鎴栧垱寤虹储寮?    pub fn get_or_create(&mut self, name: &str, config: AltIndexConfig) -> &mut AltIndex {
        self.indexes
            .entry(name.to_string())
            .or_insert_with(|| AltIndex::new(config))
    }

    /// 鑾峰彇绱㈠紩
    pub fn get(&self, name: &str) -> Option<&AltIndex> {
        self.indexes.get(name)
    }

    /// 鑾峰彇绱㈠紩锛堝彲鍙橈級
    pub fn get_mut(&mut self, name: &str) -> Option<&mut AltIndex> {
        self.indexes.get_mut(name)
    }

    /// 鍒楀嚭鎵€鏈夌储寮曞悕
    pub fn list(&self) -> Vec<&str> {
        self.indexes.keys().map(|s| s.as_str()).collect()
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_linear_segment_predict() {
        let seg = LinearSegment {
            start_key: 0,
            end_key: 100,
            slope: 1.0,
            intercept: 0.0,
            max_error: 0,
        };
        assert_eq!(seg.predict(50), 50);
        assert_eq!(seg.predict(0), 0);
    }

    #[test]
    fn test_linear_segment_from_two_points() {
        let seg = LinearSegment::from_two_points(0, 0, 100, 200);
        assert_eq!(seg.predict(0), 0);
        assert_eq!(seg.predict(50), 100);
        assert_eq!(seg.predict(100), 200);
    }

    #[test]
    fn test_gpl_segment_empty() {
        let segs = gpl_segment(&[], 8);
        assert!(segs.is_empty());
    }

    #[test]
    fn test_gpl_segment_single() {
        let segs = gpl_segment(&[(42, 7)], 8);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_key, 42);
    }

    #[test]
    fn test_gpl_segment_linear() {
        let data: Vec<(i64, usize)> = (0..100).map(|i| (i, i as usize * 2)).collect();
        let segs = gpl_segment(&data, 0);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_key, 0);
        assert_eq!(segs[0].end_key, 99);
    }

    #[test]
    fn test_gpl_segment_nonlinear() {
        let data = vec![
            (0, 0),
            (1, 1),
            (2, 4),
            (3, 9),
            (4, 16),
        ];
        let segs = gpl_segment(&data, 1);
        assert!(segs.len() >= 2);
    }

    #[test]
    fn test_gpl_segment_preserves_endpoints() {
        let data = vec![(0, 0), (10, 20), (20, 40)];
        let segs = gpl_segment(&data, 0);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].max_error, 0);
    }

    #[test]
    fn test_alt_index_insert_and_lookup() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        for i in 0..50i64 {
            idx.insert(i, (i * 3) as usize);
        }
        idx.build();

        assert_eq!(idx.lookup(10), Some(30));
        assert_eq!(idx.lookup(49), Some(147));
        assert_eq!(idx.lookup(50), None);
    }

    #[test]
    fn test_alt_index_auto_build() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        idx.insert(1, 100);
        idx.insert(2, 200);
        idx.insert(3, 300);

        assert_eq!(idx.lookup(2), Some(200));
        assert!(!idx.dirty);
    }

    #[test]
    fn test_alt_index_range_query() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        for i in 0..20i64 {
            idx.insert(i, i as usize);
        }
        idx.build();

        let results = idx.range_query(5, 10);
        assert_eq!(results.len(), 6);
        assert_eq!(results[0], (5, 5));
        assert_eq!(results[5], (10, 10));
    }

    #[test]
    fn test_alt_index_remove() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        idx.insert(1, 10);
        idx.insert(2, 20);
        idx.build();

        assert!(idx.remove(1));
        assert_eq!(idx.lookup(1), None);
        assert_eq!(idx.lookup(2), Some(20));
    }

    #[test]
    fn test_alt_index_stats() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        for i in 0..100i64 {
            idx.insert(i, i as usize);
        }
        idx.build();

        idx.lookup(10);
        idx.lookup(20);
        idx.lookup(50);

        let stats = idx.stats();
        assert_eq!(stats.num_keys, 100);
        assert!(stats.num_segments >= 1);
    }

    #[test]
    fn test_alt_index_large_dataset() {
        let mut idx = AltIndex::new(AltIndexConfig {
            max_error: 16,
            use_art_fallback: true,
        });

        for i in 0..1000i64 {
            idx.insert(i, (i * 7) as usize);
        }
        idx.build();

        for i in (0..1000).step_by(50) {
            assert_eq!(idx.lookup(i), Some((i * 7) as usize));
        }
        assert_eq!(idx.lookup(1000), None);
    }

    #[test]
    fn test_alt_index_sparse_keys() {
        let mut idx = AltIndex::new(AltIndexConfig {
            max_error: 64,
            use_art_fallback: true,
        });

        let keys = [1, 100, 1000, 10000, 100000];
        for &k in &keys {
            idx.insert(k, k as usize * 2);
        }
        idx.build();

        for &k in &keys {
            assert_eq!(idx.lookup(k), Some(k as usize * 2));
        }
        assert_eq!(idx.lookup(50), None);
    }

    #[test]
    fn test_alt_index_manager() {
        let mut mgr = AltIndexManager::new();
        mgr.get_or_create("users", AltIndexConfig::default());

        {
            let idx = mgr.get_mut("users").unwrap();
            idx.insert(1, 100);
            idx.build();
        }

        let idx = mgr.get_mut("users").unwrap();
        assert_eq!(idx.lookup(1), Some(100));

        assert!(mgr.list().contains(&"users"));
    }

    #[test]
    fn test_alt_index_negative_keys() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        idx.insert(-100, 1);
        idx.insert(-50, 2);
        idx.insert(0, 3);
        idx.insert(50, 4);
        idx.build();

        assert_eq!(idx.lookup(-100), Some(1));
        assert_eq!(idx.lookup(-50), Some(2));
        assert_eq!(idx.lookup(0), Some(3));
        assert_eq!(idx.lookup(50), Some(4));
    }

    #[test]
    fn test_gpl_segment_error_bound() {
        let data = vec![
            (0, 10),
            (1, 11),
            (2, 13),
            (3, 12),
            (4, 14),
        ];
        let segs = gpl_segment(&data, 2);
        for seg in &segs {
            assert!(seg.max_error <= 2);
        }
    }

    #[test]
    fn test_art_insert_lookup() {
        let mut art = ArtNode::new();
        art.insert(100, 1, 0);
        art.insert(200, 2, 0);
        art.insert(300, 3, 0);

        assert_eq!(art.lookup(100, 0), Some(1));
        assert_eq!(art.lookup(200, 0), Some(2));
        assert_eq!(art.lookup(300, 0), Some(3));
        assert_eq!(art.lookup(400, 0), None);
    }

    #[test]
    fn test_art_conflict_keys() {
        let mut art = ArtNode::new();
        // 閿叡浜墠缂€瀛楄妭锛屾祴璇曞垎瑁傝矾寰?        art.insert(0x0001_0000i64, 10, 0);
        art.insert(0x0001_0001i64, 20, 0);
        art.insert(0x0002_0000i64, 30, 0);

        assert_eq!(art.lookup(0x0001_0000i64, 0), Some(10));
        assert_eq!(art.lookup(0x0001_0001i64, 0), Some(20));
        assert_eq!(art.lookup(0x0002_0000i64, 0), Some(30));
    }

    #[test]
    fn test_alt_index_update_value() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        idx.insert(5, 100);
        idx.build();
        assert_eq!(idx.lookup(5), Some(100));

        idx.insert(5, 200);
        assert_eq!(idx.lookup(5), Some(200));
    }

    #[test]
    fn test_alt_index_empty_lookup() {
        let mut idx = AltIndex::new(AltIndexConfig::default());
        assert_eq!(idx.lookup(1), None);
        assert!(idx.is_empty());
    }
}
