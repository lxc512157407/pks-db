/// ALT-Index 索引操作实现
use super::super::art::ArtNode;
use super::super::gpl::{gpl_segment, LinearSegment};
use super::types::{AltIndexConfig, AltIndexData, AltIndexStats};
use std::collections::BTreeMap;

/// ALT-Index — 两层混合学习型索引
pub struct AltIndex {
    pub(crate) data: AltIndexData,
}

impl AltIndex {
    /// 创建新的 ALT-Index
    pub fn new(config: AltIndexConfig) -> Self {
        AltIndex {
            data: AltIndexData {
                segments: Vec::new(),
                art: ArtNode::new(),
                data: BTreeMap::new(),
                config,
                dirty: false,
                learned_hits: 0,
                art_hits: 0,
            },
        }
    }

    /// 插入键值对
    pub fn insert(&mut self, key: i64, value: usize) {
        self.data.data.insert(key, value);
        self.data.dirty = true;
    }

    /// 批量构建索引
    pub fn build(&mut self) {
        if self.data.data.is_empty() {
            self.data.segments.clear();
            self.data.art = ArtNode::new();
            self.data.dirty = false;
            return;
        }
        let sorted: Vec<(i64, usize)> = self.data.data.iter().map(|(&k, &v)| (k, v)).collect();
        self.data.segments = gpl_segment(&sorted, self.data.config.max_error);
        self.data.art = ArtNode::new();
        for seg in &self.data.segments {
            for (&k, &v) in self.data.data.range(seg.start_key..=seg.end_key) {
                let predicted = seg.predict(k);
                if predicted != v {
                    self.data.art.insert(k, v, 0);
                }
            }
        }
        self.data.dirty = false;
    }

    /// 精确查找
    pub fn lookup(&mut self, key: i64) -> Option<usize> {
        if self.data.dirty {
            self.build();
        }
        for seg in &self.data.segments {
            if key >= seg.start_key && key <= seg.end_key {
                let predicted = seg.predict(key);
                if let Some(&actual) = self.data.data.get(&key) {
                    if predicted == actual {
                        self.data.learned_hits += 1;
                        return Some(actual);
                    }
                }
                break;
            }
        }
        if self.data.config.use_art_fallback {
            if let Some(value) = self.data.art.lookup(key, 0) {
                self.data.art_hits += 1;
                return Some(value);
            }
        }
        self.data.data.get(&key).copied()
    }

    /// 范围查询
    pub fn range_query(&mut self, start: i64, end: i64) -> Vec<(i64, usize)> {
        if self.data.dirty {
            self.build();
        }
        self.data
            .data
            .range(start..=end)
            .map(|(&k, &v)| (k, v))
            .collect()
    }

    /// 获取分段信息
    pub fn segments(&self) -> &[LinearSegment] {
        &self.data.segments
    }

    /// 获取统计信息
    pub fn stats(&self) -> AltIndexStats {
        let total = self.data.learned_hits + self.data.art_hits;
        AltIndexStats {
            num_segments: self.data.segments.len(),
            num_keys: self.data.data.len(),
            learned_hits: self.data.learned_hits,
            art_hits: self.data.art_hits,
            learned_ratio: if total > 0 {
                self.data.learned_hits as f64 / total as f64
            } else {
                0.0
            },
        }
    }

    /// 删除键
    pub fn remove(&mut self, key: i64) -> bool {
        if self.data.data.remove(&key).is_some() {
            self.data.dirty = true;
            true
        } else {
            false
        }
    }

    /// 键数量
    pub fn len(&self) -> usize {
        self.data.data.len()
    }
    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.data.data.is_empty()
    }
}
