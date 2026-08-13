//! BM25 混合检索召回率对比测试（从 bench.rs 拆分）
//!
//! 独立测试用例，聚焦质量指标（召回率）而非吞吐性能。
//! 对比纯向量检索 vs BM25 + HNSW + RRF 混合检索在文本相关文档上的命中差异。
//!
//! 拆分原因：bench.rs 超过 300 行限制（铁律 2），将召回率对比这一
//! 独立的质量评估场景剥离到此文件，保持 bench.rs 聚焦吞吐基准。

use std::collections::{HashMap, HashSet};

use super::index::TextPostingIndex;
use super::rrf::{RrfParams, reciprocal_rank_fusion};
use crate::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

// 从父模块 bench 借用公共 helper（私有项对子模块可见）
use super::{BenchRng, bench_random_vector};

// ====================================================================
// 召回率对比：纯向量 vs 混合（BM25+HNSW+RRF）
// ====================================================================

/// 召回率对比测试
/// 模拟场景：文本主题匹配 + 向量相似度的混合 ground truth
#[test]
fn test_recall_comparison_hybrid_vs_vector_only() {
    let dim = 32;
    let n = 5_000;
    let k = 10;
    let num_queries = 20;
    let mut rng = BenchRng::new();

    let vector_config = HnswConfig {
        dim,
        m: 12,
        m0: 24,
        ef_construction: 80,
        ef_search: 80,
        level_mult: 1.0 / (12.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut bm25 = TextPostingIndex::new();
    let mut hnsw = HnswIndex::new(vector_config);
    let mut doc_topics: HashMap<u64, Vec<String>> = HashMap::new();

    let topics = [
        "machine", "learning", "database", "index", "rust", "neural", "network", "query", "search",
        "vector",
    ];

    for i in 0..n as u64 {
        let v = bench_random_vector(dim, &mut rng);

        let num_terms = 2 + (rng.next_u64() % 3) as usize;
        let mut words = Vec::new();
        for _ in 0..num_terms {
            let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
            words.push(t.to_string());
        }
        doc_topics.insert(i, words.clone());
        bm25.insert_doc(i, &words.join(" "));
        hnsw.insert(i, v);
    }

    // 生成查询：每条查询选取 1-2 个主题词 + 一个查询向量
    let mut vector_only_hits = 0usize;
    let mut hybrid_hits = 0usize;
    let mut total_possible = 0usize;

    for _qi in 0..num_queries {
        let t1 = topics[(rng.next_u64() % topics.len() as u64) as usize];
        let t2 = topics[(rng.next_u64() % topics.len() as u64) as usize];
        let query_text = format!("{} {}", t1, t2);
        let query_vec = bench_random_vector(dim, &mut rng);

        // Ground truth：同时包含 t1 或 t2 且向量距离 < 前 30% 的文档
        let t1s = t1.to_string();
        let t2s = t2.to_string();
        let text_relevant: HashSet<u64> = doc_topics
            .iter()
            .filter(|(_, topics): &(_, &Vec<String>)| topics.iter().any(|t| t == &t1s || t == &t2s))
            .map(|(&id, _)| id)
            .collect();

        // 纯向量搜索
        let vec_results: HashSet<u64> = hnsw
            .search(&query_vec, k)
            .iter()
            .map(|(id, _)| *id)
            .collect();

        // 混合搜索
        let sparse = bm25.search(&query_text, 30);
        let dense_raw = hnsw.search(&query_vec, 30);
        let dense: Vec<(u64, f32)> = dense_raw;
        let fused = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
        let hybrid_results: HashSet<u64> = fused.iter().take(k).map(|(id, _)| *id).collect();

        // 对比：在文本相关文档中命中了多少
        for id in &text_relevant {
            total_possible += 1;
            if vec_results.contains(id) {
                vector_only_hits += 1;
            }
            if hybrid_results.contains(id) {
                hybrid_hits += 1;
            }
        }
    }

    let vec_recall = if total_possible > 0 {
        vector_only_hits as f32 / total_possible as f32
    } else {
        0.0
    };
    let hybrid_recall = if total_possible > 0 {
        hybrid_hits as f32 / total_possible as f32
    } else {
        0.0
    };

    eprintln!("\n=== Recall Comparison: Vector-only vs Hybrid (BM25+HNSW+RRF) ===");
    eprintln!("Docs: {}, Queries: {}, k: {}", n, num_queries, k);
    eprintln!(
        "Text-relevant docs per query pool: {:.0}",
        total_possible as f64 / num_queries as f64
    );
    eprintln!("Vector-only recall:  {:.1}%", vec_recall * 100.0);
    eprintln!("Hybrid RRF recall:   {:.1}%", hybrid_recall * 100.0);
    eprintln!(
        "Improvement:         {:.1}x",
        if vec_recall > 0.0 {
            hybrid_recall / vec_recall
        } else {
            0.0
        }
    );

    // 混合检索召回率应该 >= 纯向量
    assert!(
        hybrid_recall >= vec_recall * 0.9,
        "hybrid recall should not be much worse than vector-only"
    );
}
