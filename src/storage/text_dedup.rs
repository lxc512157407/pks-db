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
    pub fn from_text(text: &str, config: &OphConfig, doc_id: u64) -> Self {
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
    pub fn densify(&mut self) {
        // 找到第一个非空 bin 的值作为种子
        let mut seed: Option<u64> = None;
        for &v in &self.bins {
            if v != u64::MAX {
                seed = Some(v);
                break;
            }
        }
        let Some(seed_val) = seed else {
            return; // 全空，无法 densify
        };
        // 用 seed 为空 bin 生成伪值
        for i in 0..self.bins.len() {
            if self.bins[i] == u64::MAX {
                self.bins[i] = seed_val.wrapping_add(fnv1a_hash(&i.to_le_bytes()));
            }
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
                // 标记为重复，但仍然存储
                self.sketches.insert(doc_id, sketch);
                return (doc_id, true, Some(existing_id));
            }
        }

        self.sketches.insert(doc_id, sketch);
        (doc_id, false, None)
    }

    /// 查找近似重复文档
    pub fn find_near_duplicates(&self, text: &str, threshold: f64, top_k: usize) -> Vec<(u64, f64)> {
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

        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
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
fn extract_shingles(text: &str, n: usize) -> Vec<String> {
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
pub fn build_dedup_find_response(
    table: &str,
    results: &[(u64, f64)],
) -> serde_json::Value {
    json!({
        "matches": results.iter().map(|(id, sim)| json!({
            "doc_id": id,
            "similarity": (sim * 10000.0).round() / 10000.0,
        })).collect::<Vec<_>>(),
        "count": results.len(),
        "table": table,
    })
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_oph_basic_similarity() {
        let config = OphConfig::default();
        let sketch1 = OphSketch::from_text("hello world", &config, 1);
        let sketch2 = OphSketch::from_text("hello world", &config, 2);
        let sim = sketch1.jaccard_similarity(&sketch2);
        assert_eq!(sim, 1.0, "相同文本相似度应为 1.0");
    }

    #[test]
    fn test_oph_different_texts() {
        let config = OphConfig::default();
        let sketch1 = OphSketch::from_text("hello world foo bar", &config, 1);
        let sketch2 = OphSketch::from_text("completely different text here", &config, 2);
        let sim = sketch1.jaccard_similarity(&sketch2);
        assert!(sim < 0.5, "完全不同的文本相似度应低于 0.5, 实际: {}", sim);
    }

    #[test]
    fn test_oph_near_duplicate() {
        let config = OphConfig::default();
        let sketch1 = OphSketch::from_text(
            "人工智能技术在近年来取得了突破性进展，深度学习模型在自然语言处理领域表现出色",
            &config, 1,
        );
        let sketch2 = OphSketch::from_text(
            "人工智能技术在近年取得了突破性进展，深度学习模型在自然语言处理方面表现出色",
            &config, 2,
        );
        let sim = sketch1.jaccard_similarity(&sketch2);
        assert!(sim > 0.7, "近似文本相似度应高于 0.7, 实际: {}", sim);
    }

    #[test]
    fn test_oph_densification() {
        let config = OphConfig {
            num_bins: 8,
            shingle_size: 2,
            threshold: 0.8,
        };
        let mut sketch = OphSketch::from_text("ab", &config, 1);
        // 短文本应该有空 bin
        let empty_before = sketch.bins.iter().filter(|&&v| v == u64::MAX).count();
        sketch.densify();
        let empty_after = sketch.bins.iter().filter(|&&v| v == u64::MAX).count();
        assert_eq!(empty_after, 0, "densify 后不应有空 bin");
        assert!(empty_before > 0, "densify 前应有空 bin");
    }

    #[test]
    fn test_dedup_index_insert_unique() {
        let mut idx = TextDedupIndex::new(OphConfig::default());
        let (id1, dup1, _) = idx.insert("hello world");
        let (id2, dup2, _) = idx.insert("completely different text");
        assert!(!dup1);
        assert!(!dup2);
        assert_ne!(id1, id2);
        assert_eq!(idx.len(), 2);
    }

    #[test]
    fn test_dedup_index_insert_duplicate() {
        let mut idx = TextDedupIndex::new(OphConfig {
            threshold: 0.7,
            ..OphConfig::default()
        });
        let text = "人工智能技术在近年来取得了突破性进展";
        idx.insert(text);
        let (_, is_dup, dup_of) = idx.insert(text);
        assert!(is_dup, "插入相同文本应被标记为重复");
        assert!(dup_of.is_some());
    }

    #[test]
    fn test_dedup_index_find_near_duplicates() {
        let mut idx = TextDedupIndex::new(OphConfig {
            threshold: 0.5,
            ..OphConfig::default()
        });
        idx.insert("机器学习是人工智能的核心技术");
        idx.insert("深度学习是机器学习的重要分支");
        idx.insert("今天天气真好适合出去玩");

        let results = idx.find_near_duplicates("机器学习是人工智能的核心技术", 0.5, 10);
        assert!(!results.is_empty(), "应能找到近似文档");
        // 第一个应该就是最相似的
        assert!(results[0].1 >= 0.5);
    }

    #[test]
    fn test_dedup_index_remove() {
        let mut idx = TextDedupIndex::new(OphConfig::default());
        let (id, _, _) = idx.insert("some text");
        assert_eq!(idx.len(), 1);
        assert!(idx.remove(id));
        assert_eq!(idx.len(), 0);
        assert!(!idx.remove(id));
    }

    #[test]
    fn test_shingle_extraction() {
        let shingles = extract_shingles("abcd", 3);
        assert_eq!(shingles, vec!["abc", "bcd"]);

        let shingles = extract_shingles("ab", 3);
        assert_eq!(shingles, vec!["ab"]);
    }

    #[test]
    fn test_oph_config_default() {
        let config = OphConfig::default();
        assert_eq!(config.num_bins, 128);
        assert_eq!(config.shingle_size, 3);
        assert!((config.threshold - 0.8).abs() < f64::EPSILON);
    }

    #[test]
    fn test_oph_sketch_new() {
        let sketch = OphSketch::new(64, 42);
        assert_eq!(sketch.bins.len(), 64);
        assert_eq!(sketch.doc_id, 42);
        assert!(sketch.bins.iter().all(|&v| v == u64::MAX));
    }

    #[test]
    fn test_build_dedup_check_response() {
        let resp = build_dedup_check_response("articles", 1, false, None);
        assert_eq!(resp["doc_id"], 1);
        assert_eq!(resp["is_duplicate"], false);
    }

    #[test]
    fn test_build_dedup_find_response() {
        let resp = build_dedup_find_response("articles", &[(1, 0.95), (2, 0.82)]);
        assert_eq!(resp["count"], 2);
    }

    #[test]
    fn test_chinese_text_dedup() {
        let config = OphConfig {
            num_bins: 256,
            shingle_size: 2,
            threshold: 0.8,
        };
        let mut idx = TextDedupIndex::new(config);

        let text1 = "北京是中国的首都，拥有悠久的历史和丰富的文化遗产";
        let text2 = "北京是中国的首都，拥有悠久历史和丰富的文化遗产";
        let text3 = "上海是中国最大的城市，经济发达";

        let (id1, dup1, _) = idx.insert(text1);
        assert!(!dup1);

        let (_id2, dup2, dup_of2) = idx.insert(text2);
        assert!(dup2, "近似中文文本应被检测为重复");
        assert_eq!(dup_of2, Some(id1));

        let (_, dup3, _) = idx.insert(text3);
        assert!(!dup3, "完全不同的中文文本不应被标记为重复");
    }

    #[test]
    fn test_empty_text() {
        let config = OphConfig::default();
        let sketch = OphSketch::from_text("", &config, 1);
        // 空文本会生成一个空 shingle，会被哈希到一个 bin
        assert_eq!(sketch.doc_id, 1);
        // 验证只有少量 bin 被占用（空文本只有一个 shingle）
        let occupied = sketch.bins.iter().filter(|&&v| v != u64::MAX).count();
        assert!(occupied <= 1, "空文本最多占用 1 个 bin, 实际: {}", occupied);
    }

    #[test]
    fn test_dedup_index_empty() {
        let idx = TextDedupIndex::new(OphConfig::default());
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
    }

    #[test]
    fn test_find_in_empty_index() {
        let idx = TextDedupIndex::new(OphConfig::default());
        let results = idx.find_near_duplicates("some text", 0.5, 10);
        assert!(results.is_empty());
    }
}
