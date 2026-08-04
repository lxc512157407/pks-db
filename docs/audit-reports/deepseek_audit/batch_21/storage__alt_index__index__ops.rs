/// ALT-Index 索引操作实现
use super::super::art::ArtNode;
use super::super::gpl::{LinearSegment, gpl_segment};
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
                active_segments: Vec::new(),
                active_art: ArtNode::new(),
                data: BTreeMap::new(),
                config,
                dirty: false,
                dirty_count: 0,
                rebuilding: false,
                learned_hits: 0,
                art_hits: 0,
            },
        }
    }

    /// 插入键值对
    pub fn insert(&mut self, key: i64, value: usize) {
        self.data.data.insert(key, value);
        self.data.dirty = true;
        self.data.dirty_count += 1;
    }

    /// 批量构建索引
    pub fn build(&mut self) {
        if self.data.rebuilding {
            return;
        }
        self.data.rebuilding = true;

        let (building_segments, building_art) = if self.data.data.is_empty() {
            (Vec::new(), ArtNode::new())
        } else {
            let sorted: Vec<(i64, usize)> = self.data.data.iter().map(|(&k, &v)| (k, v)).collect();
            let building_segments = gpl_segment(&sorted, self.data.config.max_error);
            let mut building_art = ArtNode::new();
            for seg in &building_segments {
                for (&k, &v) in self.data.data.range(seg.start_key..=seg.end_key) {
                    let predicted = seg.predict(k);
                    if predicted != v {
                        building_art.insert(k, v, 0);
                    }
                }
            }
            (building_segments, building_art)
        };

        let _old_segments = std::mem::replace(&mut self.data.active_segments, building_segments);
        let _old_art = std::mem::replace(&mut self.data.active_art, building_art);
        self.data.dirty = false;
        self.data.dirty_count = 0;
        self.data.rebuilding = false;
    }

    /// 精确查找
    ///
    /// 增量重建策略：当脏操作数小于阈值时，跳过 O(n) 全量重建，
    /// 直接使用 BTreeMap 查找（O(log n)）。仅在脏操作累积到一定比例时触发重建。
    pub fn lookup(&mut self, key: i64) -> Option<usize> {
        if self.data.dirty && self.should_rebuild() {
            self.build();
        }
        // 索引已构建（非 dirty）时尝试学习型索引快速路径
        if !self.data.dirty {
            for seg in &self.data.active_segments {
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
                if let Some(value) = self.data.active_art.lookup(key, 0) {
                    if self.data.data.get(&key).copied() == Some(value) {
                        self.data.art_hits += 1;
                        return Some(value);
                    }
                }
            }
        }
        // BTreeMap 兜底：dirty 状态下直接走此路径
        self.data.data.get(&key).copied()
    }

    /// 判断是否应该触发全量重建
    ///
    /// 当脏操作数超过总数据量的 1/8 或绝对阈值 16 时触发重建。
    /// 少量写入时直接走 BTreeMap（O(log n)），避免 O(n) 重建开销。
    fn should_rebuild(&self) -> bool {
        let total = self.data.data.len();
        let threshold = (total / 8).max(16);
        self.data.dirty_count >= threshold
    }

    /// 范围查询
    pub fn range_query(&mut self, start: i64, end: i64) -> Vec<(i64, usize)> {
        // 验证参数：start 不能大于 end
        if start > end {
            return vec![];
        }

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
        &self.data.active_segments
    }

    /// 获取统计信息
    pub fn stats(&self) -> AltIndexStats {
        let total = self.data.learned_hits + self.data.art_hits;
        AltIndexStats {
            num_segments: self.data.active_segments.len(),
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
            self.data.dirty_count += 1;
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
