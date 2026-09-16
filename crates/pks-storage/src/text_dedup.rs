//! 实现成熟度: [Partial]
//!
/// One Permutation Hashing (OPH) 文本去重
///
/// 论文: "Near-Duplicate Text Alignment with One Permutation Hashing"
/// 作者: Zhencan Peng, Yuheng Zhang, Dong Deng (Rutgers University)
/// 来源: SIGMOD 2025
///
/// 核心思想:
/// - MinHash 用 k 个独立哈希函数生成 sketch，空间开销 O(k)
/// - OPH 只用 1 个哈希函数，将哈希空间分为 K 个 bin，每个 bin 取最小值
/// - 空间效率提升 k 倍，精度与 k 个独立 MinHash 等价
///
/// DSQP 集成:
/// ```json
/// {"operation": "dedup_check", "table": "articles", "data": {"content": "待检查文本"}, "dedup_threshold": 0.8}
/// {"operation": "dedup_find",  "table": "articles", "query_text": "搜索文本", "dedup_threshold": 0.7, "top_k": 10}
/// ```
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;

// ========================================================================
// OPH Sketch
// ========================================================================

/// OPH 配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OphConfig {
    /// bin 数量（等价于 MinHash 的 k 值，但只用 1 个哈希函数）
    pub num_bins: usize,
    /// shingle 大小（字符级 n-gram）
    pub shingle_size: usize,
    /// Jaccard 相似度阈值（0.0 - 1.0）
    pub threshold: f64,
}

impl Default for OphConfig {
    fn default() -> Self {
        OphConfig {
            num_bins: 128,
            shingle_size: 3,
            threshold: 0.8,
        }
    }
}

/// One Permutation Hashing Sketch
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OphSketch {
    /// 每个 bin 的最小哈希值（u64::MAX 表示空 bin）
    pub bins: Vec<u64>,
    /// 文档 ID
    pub doc_id: u64,
}

impl OphSketch {
    /// 创建空 sketch
    pub fn new(num_bins: usize, doc_id: u64) -> Self {
        OphSketch {
            bins: vec![u64::MAX; num_bins],
            doc_id,
        }
    }

    /// 从文本生成 sketch
    ///
    /// --- 审计备注（🔴-8 text_dedup 除零） ---
    /// `config.num_bins == 0` 时提前返回空 sketch（70-71 行），避免 `hash % 0` 除零 panic。
    /// 空 bins 的 sketch 在 `jaccard_similarity`（长度不等直接返 0.0）和 `densify`
    /// 等下游操作中均能正确处理，不产生错误结果。
    pub fn from_text(text: &str, config: &OphConfig, doc_id: u64) -> Self {
        // 退化配置保护：num_bins=0 时无 bin 可分配，`hash % 0` 会除零 panic。
        // 返回空 sketch（jaccard_similarity/densify 均已正确处理空 bins）。
        if config.num_bins == 0 {
            return OphSketch::new(0, doc_id);
        }
        let shingles = extract_shingles(text, config.shingle_size);
        let mut sketch = OphSketch::new(config.num_bins, doc_id);

        for shingle in &shingles {
            let hash = fnv1a_hash(shingle.as_bytes());
            let bin_idx = (hash % config.num_bins as u64) as usize;
            if hash < sketch.bins[bin_idx] {
                sketch.bins[bin_idx] = hash;
            }
        }

        sketch
    }

    /// 估算 Jaccard 相似度
    pub fn jaccard_similarity(&self, other: &OphSketch) -> f64 {
        if self.bins.len() != other.bins.len() {
            return 0.0;
        }
        let mut matches = 0usize;
        let mut total = 0usize;
        for i in 0..self.bins.len() {
            let a = self.bins[i];
            let b = other.bins[i];
            if a == u64::MAX && b == u64::MAX {
                continue; // 两个都空，不计入
            }
            total += 1;
            if a == b && a != u64::MAX {
                matches += 1;
            }
        }
        if total == 0 {
            return 0.0;
        }
        matches as f64 / total as f64
    }

    /// 使用 densification 处理空 bin（Li et al. 2012 优化）
    ///
    /// H71 修复：使用相邻非空 bin 的值填充空 bin，而非单一种子值。
    /// 这是标准的 One Permutation Hashing (OPH) densification 算法，
    /// 参考 Li, Konig, and Gui (2012) "b-Bit Minwise Hashing for Estimating Three-Way Similarities"
    pub fn densify(&mut self) {
        let len = self.bins.len();
        if len == 0 {
            return;
        }

        // 检查是否有非空 bin
        let has_non_empty = self.bins.iter().any(|&v| v != u64::MAX);
        if !has_non_empty {
            return; // 全空，无法 densify
        }

        // H71: 使用左右最近非空 bin 的值填充空 bin
        // 这比单一种子值更准确，因为保留了局部哈希分布特性
        for i in 0..len {
            if self.bins[i] != u64::MAX {
                continue;
            }

            // 向右搜索最近的非空 bin
            let mut right_val = None;
            for j in 1..len {
                let idx = (i + j) % len;
                if self.bins[idx] != u64::MAX {
                    right_val = Some(self.bins[idx]);
                    break;
                }
            }

            // 向左搜索最近的非空 bin
            let mut left_val = None;
            for j in 1..len {
                let idx = (i + len - j) % len;
                if self.bins[idx] != u64::MAX {
                    left_val = Some(self.bins[idx]);
                    break;
                }
            }

            // 使用最近的非空 bin 值（优先右边，因为搜索顺序）
            // B82 FIX: release-active check (tie-lv 12, no debug_assert)
            let filled = right_val.or(left_val);
            if filled.is_none() {
                tracing::warn!(
                    bin_index = i,
                    "B82: densify both-direction searches failed, filled u64::MAX; later Jaccard computation may misbehave"
                );
            }
            self.bins[i] = filled.unwrap_or(u64::MAX);
        }
    }
}

// ========================================================================
// Text Dedup Index
// ========================================================================

/// 文本去重索引（每表一个）
pub struct TextDedupIndex {
    /// OPH 配置
    config: OphConfig,
    /// doc_id → OphSketch
    sketches: HashMap<u64, OphSketch>,
    /// 下一个 doc_id
    next_id: u64,
}

impl TextDedupIndex {
    pub fn new(config: OphConfig) -> Self {
        TextDedupIndex {
            config,
            sketches: HashMap::new(),
            next_id: 1,
        }
    }

    /// 插入文本，返回 (doc_id, is_duplicate, duplicate_of)
    pub fn insert(&mut self, text: &str) -> (u64, bool, Option<u64>) {
        let doc_id = self.next_id;
        self.next_id += 1;

        let mut sketch = OphSketch::from_text(text, &self.config, doc_id);
        sketch.densify();

        // 检查是否近似重复
        for (&existing_id, existing_sketch) in &self.sketches {
            let sim = sketch.jaccard_similarity(existing_sketch);
            if sim >= self.config.threshold {
                // 标记为重复，不存储 sketch 避免重复文本积累
                return (doc_id, true, Some(existing_id));
            }
        }

        self.sketches.insert(doc_id, sketch);
        (doc_id, false, None)
    }

    /// 查找近似重复文档
    pub fn find_near_duplicates(
        &self,
        text: &str,
        threshold: f64,
        top_k: usize,
    ) -> Vec<(u64, f64)> {
        let mut query_sketch = OphSketch::from_text(text, &self.config, 0);
        query_sketch.densify();

        let mut results: Vec<(u64, f64)> = self
            .sketches
            .values()
            .filter_map(|sketch| {
                let sim = query_sketch.jaccard_similarity(sketch);
                if sim >= threshold {
                    Some((sketch.doc_id, sim))
                } else {
                    None
                }
            })
            .collect();

        // B83: Jaccard NaN 检测 — NaN 排序不稳定且无告警
        results.sort_by(|a, b| {
            if let Some(cmp) = b.1.partial_cmp(&a.1) {
                cmp
            } else {
                tracing::warn!("B83: NaN detected during Jaccard similarity sort, degrading to Equal for stability");
                std::cmp::Ordering::Equal
            }
        });
        results.truncate(top_k);
        results
    }

    /// 删除文档
    pub fn remove(&mut self, doc_id: u64) -> bool {
        self.sketches.remove(&doc_id).is_some()
    }

    /// 文档数量
    pub fn len(&self) -> usize {
        self.sketches.len()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.sketches.is_empty()
    }
}

// ========================================================================
// Helpers
// ========================================================================

/// FNV-1a 哈希（与 quotient_filter.rs 一致）
fn fnv1a_hash(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in data {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 提取字符级 shingles（n-grams）
pub fn extract_shingles(text: &str, n: usize) -> Vec<String> {
    if text.len() < n {
        return vec![text.to_string()];
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < n {
        return vec![text.to_string()];
    }
    (0..=chars.len() - n)
        .map(|i| chars[i..i + n].iter().collect())
        .collect()
}

/// 构造去重检查响应
pub fn build_dedup_check_response(
    table: &str,
    doc_id: u64,
    is_duplicate: bool,
    duplicate_of: Option<u64>,
) -> serde_json::Value {
    json!({
        "doc_id": doc_id,
        "is_duplicate": is_duplicate,
        "duplicate_of": duplicate_of,
        "table": table,
    })
}

/// 构造去重查找响应
pub fn build_dedup_find_response(table: &str, results: &[(u64, f64)]) -> serde_json::Value {
    json!({
        "matches": results.iter().map(|(id, sim)| json!({
            "doc_id": id,
            "similarity": (sim * 10000.0).round() / 10000.0,
        })).collect::<Vec<_>>(),
        "count": results.len(),
        "table": table,
    })
}

#[cfg(test)]
mod text_dedup_tests {
    use super::*;

    fn cfg(threshold: f64) -> OphConfig {
        OphConfig { num_bins: 64, shingle_size: 3, threshold }
    }

    #[test]
    fn identical_text_detected_as_duplicate() {
        let mut idx = TextDedupIndex::new(cfg(0.8));
        let (id1, dup1, _) = idx.insert("hello world this is a test document");
        assert!(!dup1);
        let (id2, dup2, dup_of) = idx.insert("hello world this is a test document");
        assert!(dup2, "完全相同文本判重");
        assert_eq!(dup_of, Some(id1));
        assert_ne!(id1, id2);
        assert_eq!(idx.len(), 1, "重复文本不入库");
    }

    #[test]
    fn distinct_text_not_duplicate() {
        let mut idx = TextDedupIndex::new(cfg(0.95));
        idx.insert("the quick brown fox jumps over the lazy dog");
        let (_, dup, _) = idx.insert("database systems query optimization index structures");
        assert!(!dup, "语义无关文本不判重");
    }

    #[test]
    fn near_duplicate_finds_similar() {
        let mut idx = TextDedupIndex::new(cfg(0.5));
        idx.insert("one permutation hashing for near duplicate detection");
        let hits = idx.find_near_duplicates("one permutation hashing for near duplicate detection", 0.5, 5);
        assert!(!hits.is_empty(), "同文本自查询命中");
        assert!(hits[0].1 >= 0.5);
    }

    #[test]
    fn find_near_duplicates_empty_index() {
        let idx = TextDedupIndex::new(cfg(0.5));
        assert!(idx.find_near_duplicates("anything", 0.5, 5).is_empty());
    }

    #[test]
    fn remove_and_is_empty_lifecycle() {
        let mut idx = TextDedupIndex::new(cfg(0.8));
        let (id, _, _) = idx.insert("some text here");
        assert!(!idx.is_empty());
        assert!(idx.remove(id));
        assert!(!idx.remove(id), "二次删除 false");
        assert!(idx.is_empty());
    }

    #[test]
    fn zero_bins_no_panic() {
        // 🔴-8 守卫：num_bins=0 不除零 panic
        let mut idx = TextDedupIndex::new(OphConfig { num_bins: 0, shingle_size: 3, threshold: 0.8 });
        let (_, dup, _) = idx.insert("any text");
        assert!(!dup);
        assert_eq!(idx.len(), 1);
    }

    #[test]
    fn jaccard_similarity_length_mismatch_returns_zero() {
        let a = OphSketch::new(64, 1);
        let b = OphSketch::new(128, 2);
        assert_eq!(a.jaccard_similarity(&b), 0.0);
        // 双空 sketch（全 u64::MAX）→ total=0 → 0.0
        let c = OphSketch::new(64, 3);
        assert_eq!(a.jaccard_similarity(&c), 0.0);
    }

    #[test]
    fn densify_fills_empty_bins() {
        let mut s = OphSketch::from_text("ab", &OphConfig { num_bins: 64, shingle_size: 3, threshold: 0.8 }, 1);
        // 短文本只有 1 个 shingle，绝大多数 bin 为空
        assert!(s.bins.iter().filter(|&&v| v == u64::MAX).count() > 50);
        s.densify();
        assert!(s.bins.iter().filter(|&&v| v == u64::MAX).count() <= 1, "densify 后几乎无空 bin");
    }
}
