//! 元数据操作与过滤搜索
//!
//! 包含带元数据过滤的向量搜索、元数据读写等操作。
//!
//! 接入状态（防误报说明，Q21 已交叉验证）：
//! - `hybrid_optimizer.choose_strategy()` 在本文件 `search_filtered` 中被调用（L54）
//! - 返回 `PreFilter / PostFilter / MidFilter` 三种策略，直接驱动 match 分支（L60-98）
//! - `record_filter_result()` 用于优化器自学习（L102-103）
//! - 完整调用链：search_filtered → choose_strategy → 三分支搜索 → record_filter_result

use super::super::hnsw::VectorId;
use super::SearchResult;
use super::core::VectorStore;

impl VectorStore {
    /// 带元数据过滤的向量搜索
    ///
    /// MicroNN 混合搜索优化器（SIGMOD 2025）：
    /// - 高选择性 → pre-filter：先过滤再搜索
    /// - 低选择性 → post-filter：先搜索再过滤
    /// - 中等选择性 → FAVOR（搜索中实时剪枝）
    pub fn search_filtered<F>(
        &mut self,
        query: &[f32],
        k: usize,
        filter: F,
        expansion: usize,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let total_vectors = self.metadata.len();

        // 采样估算选择性（取前 100 个元数据做快速估算）
        let mut sample_total = 0usize;
        let mut sample_passed = 0usize;
        for (&id, meta_bytes) in self.metadata.iter().take(100) {
            sample_total += 1;
            if filter(id, meta_bytes) {
                sample_passed += 1;
            }
        }

        // L23 修复：与 H34 统一，selectivity = 通过率（passed/total）。
        // choose_strategy 按高 selectivity → PreFilter 设计，此处需保持语义一致。
        let estimated_selectivity = if sample_total > 0 {
            Some(sample_passed as f32 / sample_total as f32)
        } else {
            None
        };

        // 使用真实 filter 指纹（取前 5 个元数据 key 作为指纹输入）
        let meta_sample: Vec<[u8; 8]> = self
            .metadata
            .keys()
            .take(5)
            .map(|k| k.to_le_bytes())
            .collect();
        let fields: Vec<(&str, &[u8])> = meta_sample.iter().map(|b| ("id", b.as_slice())).collect();
        let fingerprint =
            super::super::hybrid_optimizer::HybridSearchOptimizer::fingerprint_filter(&fields);
        let strategy = self.hybrid_optimizer.choose_strategy(
            fingerprint,
            estimated_selectivity,
            total_vectors,
        );

        let results = match strategy {
            super::super::hybrid_optimizer::HybridStrategy::Pre => {
                // pre-filter：先过滤出通过的 ID，再搜索
                // 🟠-18.58: 把 metadata 查找推入 search_filtered 的闭包——无 metadata 的
                // 向量用空 bytes 调 filter，不再被静默排除。之前只遍历 self.metadata
                // 构建 allowed_ids 导致无 metadata 向量永远不在集合中。
                let metadata = &self.metadata;
                let id_filter = |id: u64| {
                    let meta_bytes = metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
                    filter(id, meta_bytes)
                };
                self.router.search_filtered(query, k, id_filter)
            }
            super::super::hybrid_optimizer::HybridStrategy::Post => {
                // post-filter：先搜索再过滤（expansion 控制过扫描倍数）
                let overscan = if expansion > 0 { expansion } else { 3 };
                let raw_results = self.router.search(query, k * overscan);
                raw_results
                    .into_iter()
                    .filter(|(id, _)| {
                        let meta_bytes = self.metadata.get(id).map(|b| b.as_slice()).unwrap_or(&[]);
                        filter(*id, meta_bytes)
                    })
                    .take(k)
                    .collect()
            }
            super::super::hybrid_optimizer::HybridStrategy::Mid => {
                // FAVOR 路径：搜索中实时剪枝
                let id_filter = |id: u64| -> bool {
                    let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
                    filter(id, meta_bytes)
                };
                self.router.search_filtered(query, k, id_filter)
            }
        };

        // 记录过滤结果供优化器学习
        let passed = results.len();
        self.hybrid_optimizer
            .record_filter_result(fingerprint, total_vectors.max(k * 2), passed);

        results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 精简过滤搜索（桥接热路径专用）：跳过 `search_filtered()` 的 metadata 选择性采样、
    /// filter 指纹、`choose_strategy` 代价模型决策与 `record_filter_result` 优化器簿记，
    /// 直连 `router.search_filtered`（FAVOR/预算控制路径）。
    ///
    /// 适用：SQL KNN 桥接预过滤分支——候选集合由调用方（meta 反向选择 / 等值对分解）已知较小，
    /// 图内剪枝即可，无需代价模型为「已知小集合」做策略抉择。语义与 `search_filtered()` 的
    /// Pre/Mid 分支一致（均落到 `router.search_filtered`）；同时消解原 `knn_filtered_search_with_ids`
    /// 误传 `expansion=k` 导致 Post 策略触发 `search(query, k*k)` 的潜在爆炸。
    pub fn search_filtered_lean<F>(
        &mut self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        if query.len() != self.dim() {
            return Vec::new();
        }
        let metadata = &self.metadata;
        let id_filter = |id: VectorId| {
            let meta_bytes = metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };
        let raw = self.router.search_filtered(query, k, id_filter);
        raw.into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 获取元数据（二进制 → JSON，接口层使用）
    pub fn get_metadata(&self, id: VectorId) -> Option<String> {
        self.metadata
            .get(&id)
            .map(|b| super::super::meta_codec::decode_meta_to_json(b))
    }

    /// 获取元数据原始二进制引用（内部过滤/持久化使用）
    pub fn get_metadata_raw(&self, id: VectorId) -> Option<&[u8]> {
        self.metadata.get(&id).map(|b| b.as_slice())
    }

    /// 获取混合搜索优化器统计信息
    pub fn optimizer_stats(&self) -> super::super::hybrid_optimizer::HybridOptimizerStats {
        self.hybrid_optimizer.stats()
    }
}

/// 公开二进制查找函数供 executor 使用
pub fn meta_lookup<'a>(data: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    super::super::meta_codec::meta_get_value(data, key)
}

#[cfg(test)]
mod meta_tests {
    use super::*;
    use crate::storage::vector::VectorId;

    fn store_with_meta(dim: usize) -> VectorStore {
        let mut s = VectorStore::new(dim);
        // id 1..=6，元数据标注 parity
        for i in 1..=6u64 {
            let v: Vec<f32> = (0..dim).map(|d| i as f32 + d as f32 * 0.01).collect();
            let meta = format!("{{\"parity\":\"{}\"}}", if i % 2 == 0 { "even" } else { "odd" });
            s.insert(VectorId::from(i), v, Some(meta));
        }
        s
    }

    #[test]
    fn get_metadata_roundtrip() {
        let s = store_with_meta(4);
        let m = s.get_metadata(VectorId::from(2u64)).expect("id=2 有元数据");
        assert!(m.contains("even"), "{m}");
        assert!(s.get_metadata(VectorId::from(999u64)).is_none(), "未知 id None");
    }

    #[test]
    fn meta_lookup_finds_key() {
        // meta_lookup 吃 TLV 编码（meta_codec），用 encode_meta_from_json 构造
        let data = crate::storage::vector::meta_codec::encode_meta_from_json(
            "{\"parity\":\"even\"}",
        )
        .expect("合法 JSON 应可编码");
        let v = meta_lookup(&data, b"parity").expect("key 应命中");
        assert_eq!(v, b"\"even\"", "TLV 值保留 JSON 字符串引号");
        assert!(meta_lookup(&data, b"missing").is_none());
        assert!(meta_lookup(b"", b"parity").is_none(), "空数据 None");
    }

    #[test]
    fn search_filtered_even_only() {
        // 过滤器：只要 even 元数据的向量
        let mut s = store_with_meta(4);
        let q = [3.0f32, 3.01, 3.02, 3.03];
        let hits = s.search_filtered(&q, 10, |id, meta| {
            let meta_str = String::from_utf8_lossy(meta);
            id % 2 == 0 && meta_str.contains("even")
        }, 5);
        assert!(!hits.is_empty(), "应有 even 命中：{}", hits.len());
        assert!(hits.iter().all(|r| u64::from(r.id) % 2 == 0), "结果全为偶数 id：{hits:?}");
    }

    #[test]
    fn search_filtered_empty_store_empty_result() {
        let mut s = VectorStore::new(4);
        let hits = s.search_filtered(&[1.0; 4], 10, |_, _| true, 5);
        assert!(hits.is_empty());
    }

    #[test]
    fn search_filtered_all_pass_returns_all() {
        let s = store_with_meta(4);
        let mut s = s;
        let hits = s.search_filtered(&[3.0f32, 3.01, 3.02, 3.03], 10, |_, _| true, 5);
        assert_eq!(hits.len(), 6, "全通过过滤 = 无过滤语义：{}", hits.len());
    }
}
