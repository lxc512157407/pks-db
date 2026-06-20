/// ALT-Index 鈥?涓ゅ眰娣峰悎瀛︿範鍨嬬储寮?///
/// 鏍稿績鏋舵瀯锛?///   涓婂眰锛氬涔犲瀷绱㈠紩锛堝垎娈电嚎鎬фā鍨嬶紝GPL 鍒嗗壊绠楁硶锛?///   涓嬪眰锛欰RT锛堣嚜閫傚簲鍩烘暟鏍戯紝澶勭悊瀛︿範璇樊鍖哄煙锛?
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::art::ArtNode;
use super::gpl::{gpl_segment, LinearSegment};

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

/// ALT-Index 缁熻淇℃伅
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexStats {
    pub num_segments: usize,
    pub num_keys: usize,
    pub learned_hits: u64,
    pub art_hits: u64,
    pub learned_ratio: f64,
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
    /// 鍒涘缓鏂扮殑 ALT-Index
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

        let sorted: Vec<(i64, usize)> = self.data.iter().map(|(&k, &v)| (k, v)).collect();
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

        // 灏濊瘯瀛︿範鍨嬬储寮?        for seg in &self.segments {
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

        // ART 鍥為€€
        if self.config.use_art_fallback {
            if let Some(value) = self.art.lookup(key, 0) {
                self.art_hits += 1;
                return Some(value);
            }
        }

        // 鐩存帴鏌ユ暟鎹?        self.data.get(&key).copied()
    }

    /// 鑼冨洿鏌ヨ
    pub fn range_query(&mut self, start: i64, end: i64) -> Vec<(i64, usize)> {
        if self.dirty {
            self.build();
        }
        self.data.range(start..=end).map(|(&k, &v)| (k, v)).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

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
