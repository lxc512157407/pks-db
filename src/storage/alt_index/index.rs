/// ALT-Index — 两层混合学习型索引
///
/// 核心架构：
///   上层：学习型索引（分段线性模型，GPL 分割算法）
///   下层：ART（自适应基数树，处理学习误差区域）

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::art::ArtNode;
use super::gpl::{gpl_segment, LinearSegment};

/// ALT-Index 配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexConfig {
    /// GPL 分割最大允许误差
    pub max_error: usize,
    /// 是否在查找时使用 ART 回退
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

/// ALT-Index 统计信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexStats {
    pub num_segments: usize,
    pub num_keys: usize,
    pub learned_hits: u64,
    pub art_hits: u64,
    pub learned_ratio: f64,
}

/// ALT-Index — 两层混合学习型索引
pub struct AltIndex {
    /// GPL 分割得到的线性段
    segments: Vec<LinearSegment>,
    /// ART 层：存储预测误差区域的精确映射
    art: ArtNode,
    /// 原始数据（排序后的键值对）
    data: BTreeMap<i64, usize>,
    /// 配置
    config: AltIndexConfig,
    /// 是否需要重建索引
    dirty: bool,
    /// 统计：学习型索引命中次数
    learned_hits: u64,
    /// 统计：ART 回退次数
    art_hits: u64,
}

impl AltIndex {
    /// 创建新的 ALT-Index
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

    /// 插入键值对
    pub fn insert(&mut self, key: i64, value: usize) {
        self.data.insert(key, value);
        self.dirty = true;
    }

    /// 批量构建索引
    pub fn build(&mut self) {
        if self.data.is_empty() {
            self.segments.clear();
            self.art = ArtNode::new();
            self.dirty = false;
            return;
        }

        let sorted: Vec<(i64, usize)> = self.data.iter().map(|(&k, &v)| (k, v)).collect();
        self.segments = gpl_segment(&sorted, self.config.max_error);

        // 构建 ART：存储学习型索引预测有误差的键值对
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

    /// 精确查找：先查学习型索引，误差时回退到 ART
    pub fn lookup(&mut self, key: i64) -> Option<usize> {
        if self.dirty {
            self.build();
        }

        // 尝试学习型索引
        for seg in &self.segments {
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

        // ART 回退
        if self.config.use_art_fallback {
            if let Some(value) = self.art.lookup(key, 0) {
                self.art_hits += 1;
                return Some(value);
            }
        }

        // 直接查数据
        self.data.get(&key).copied()
    }

    /// 范围查询
    pub fn range_query(&mut self, start: i64, end: i64) -> Vec<(i64, usize)> {
        if self.dirty {
            self.build();
        }
        self.data.range(start..=end).map(|(&k, &v)| (k, v)).collect()
    }

    /// 获取分段信息
    pub fn segments(&self) -> &[LinearSegment] {
        &self.segments
    }

    /// 获取统计信息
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

    /// 删除键
    pub fn remove(&mut self, key: i64) -> bool {
        if self.data.remove(&key).is_some() {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// 键数量
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// 是否为空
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
