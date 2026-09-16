/// ALT-Index 索引操作实现
use super::super::art::ArtNode;
use super::super::gpl::{LinearSegment, gpl_segment};
use super::types::{AltIndexConfig, AltIndexData, AltIndexStats};
use std::collections::BTreeMap;

/// ALT-Index — 两层混合学习型索引
pub struct AltIndex {
    pub data: AltIndexData,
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
                    if let Some(&actual) = self.data.data.get(&key)
                        && predicted == actual
                    {
                        self.data.learned_hits += 1;
                        return Some(actual);
                    }
                    break;
                }
            }
            if self.data.config.use_art_fallback
                && let Some(value) = self.data.active_art.lookup(key, 0)
                && self.data.data.get(&key).copied() == Some(value)
            {
                self.data.art_hits += 1;
                return Some(value);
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

#[cfg(test)]
mod alt_index_ops_tests {
    use super::*;

    fn idx() -> AltIndex {
        AltIndex::new(AltIndexConfig { max_error: 4, use_art_fallback: true })
    }

    fn fill(idx: &mut AltIndex, n: i64) {
        for k in 0..n {
            idx.insert(k, (k * 2) as usize);
        }
    }

    /// 插入后 BTreeMap 兜底路径可见
    #[test]
    fn insert_then_lookup_dirty_path() {
        let mut ix = idx();
        fill(&mut ix, 10);
        assert_eq!(ix.len(), 10);
        assert!(!ix.is_empty());
        // dirty 状态直接走 BTreeMap
        assert_eq!(ix.lookup(5), Some(10));
        assert_eq!(ix.lookup(99), None);
    }

    /// build 后 lookup 精确（学习型/ART/BTree 三路一致）
    #[test]
    fn build_then_lookup_exact() {
        let mut ix = idx();
        fill(&mut ix, 100);
        ix.build();
        for k in [0i64, 1, 25, 50, 99] {
            assert_eq!(ix.lookup(k), Some((k * 2) as usize), "key {k}");
        }
        assert_eq!(ix.lookup(1000), None);
    }

    /// 少量脏操作不触发重建（BTree 快路径），累积超阈值才重建
    #[test]
    fn incremental_rebuild_threshold() {
        let mut ix = idx();
        fill(&mut ix, 200);
        ix.build();

        // 少量插入：dirty 但 dirty_count < max(200/8,16)=25 → 不重建
        ix.insert(5000, 1);
        assert!(ix.data.dirty);
        assert!(!ix.should_rebuild(), "1 次脏操作不触发重建");
        assert_eq!(ix.lookup(5000), Some(1), "BTree 兜底仍精确");

        // 累积脏操作超过阈值（阈值 = max(len/8,16)，随插入量上涨：
        // 200+26 键时阈 28，故插入 40 个确保 dirty_count 41 > 阈）
        for k in 6000..6040 {
            ix.insert(k, 2);
        }
        assert!(ix.should_rebuild());
        ix.lookup(6000); // 触发 build
        assert!(!ix.data.dirty, "lookup 后重建完成");
    }

    /// range_query 含边界 + 反转范围空
    #[test]
    fn range_query_semantics() {
        let mut ix = idx();
        fill(&mut ix, 50);
        let r = ix.range_query(10, 14);
        assert_eq!(r.len(), 5, "闭区间含两端");
        assert_eq!(r[0], (10, 20));
        assert!(ix.range_query(20, 10).is_empty(), "反转范围空");
    }

    /// remove 语义
    #[test]
    fn remove_marks_dirty_and_reports() {
        let mut ix = idx();
        fill(&mut ix, 10);
        ix.build();
        assert!(ix.remove(5));
        assert!(!ix.remove(5), "重复删 false");
        assert_eq!(ix.lookup(5), None);
        assert_eq!(ix.len(), 9);
    }

    /// stats 计数（learned/art 命中区分）
    #[test]
    fn stats_tracks_hit_channels() {
        let mut ix = idx();
        fill(&mut ix, 100);
        ix.build();
        // 连续 lookup 提升命中率
        for k in 0..10 {
            let _ = ix.lookup(k);
        }
        let s = ix.stats();
        assert_eq!(s.num_keys, 100);
        assert!(s.learned_hits + s.art_hits > 0, "至少一路命中");
        assert!(s.learned_ratio >= 0.0 && s.learned_ratio <= 1.0);
    }

    /// 空索引 build/lookup 边界
    #[test]
    fn empty_index_boundaries() {
        let mut ix = idx();
        ix.build();
        assert!(ix.is_empty());
        assert!(ix.segments().is_empty());
        assert_eq!(ix.lookup(1), None);
        assert!(ix.range_query(0, 100).is_empty());
        let s = ix.stats();
        assert_eq!(s.num_keys, 0);
    }

    /// 学习段数量：线性数据 1 段
    #[test]
    fn linear_data_one_segment() {
        let mut ix = idx();
        fill(&mut ix, 200);
        ix.build();
        assert_eq!(ix.segments().len(), 1, "纯线性数据单段");
    }
}
