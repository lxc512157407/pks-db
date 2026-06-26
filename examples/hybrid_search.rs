// PKS-DB 混合检索示例（BM25 + HNSW → RRF 融合）
// 运行方式：cargo run --example hybrid_search
// 演示 Reciprocal Rank Fusion 将全文检索与向量检索结果融合

use pks_db::storage::bm25::HybridSearcher;

fn main() {
    // 1. 创建混合搜索引擎（向量维度 = 3 用于简化演示）
    let mut searcher = HybridSearcher::new(3);

    // 2. 插入文档（id, 文本, 向量, 元数据）
    searcher.insert(
        1,
        "Rust 语言高性能数据库开发指南",
        vec![1.0, 0.2, 0.1],
        None,
    );
    searcher.insert(2, "Python AI 机器学习入门教程", vec![0.1, 0.9, 0.8], None);
    searcher.insert(
        3,
        "向量检索与 Embedding 模型详解",
        vec![0.8, 0.1, 0.9],
        None,
    );
    searcher.insert(
        4,
        "Rust + AI: 嵌入式推理引擎实践",
        vec![0.9, 0.7, 0.3],
        None,
    );
    searcher.insert(5, "数据库索引优化与查询调优", vec![0.3, 0.1, 0.2], None);

    println!("=== 纯 BM25 搜索：\"Rust\" ===");
    let bm25_results = searcher.search_bm25("Rust", 3);
    for (id, score) in &bm25_results {
        println!("  doc {}: score = {:.4}", id, score);
    }

    println!("\n=== 纯向量搜索：[0.95, 0.6, 0.25] ===");
    let vec_results = searcher.search_vector(&[0.95, 0.6, 0.25], 3);
    for (id, score) in &vec_results {
        println!("  doc {}: score = {:.4}", id, score);
    }

    println!("\n=== 混合搜索（RRF 融合）：文本=\"Rust\" + 向量=[0.95, 0.6, 0.25] ===");
    let hybrid_results = searcher.search_hybrid("Rust", &[0.95, 0.6, 0.25], 3);
    for result in &hybrid_results {
        let sr = result
            .sparse_rank
            .map(|r| r.to_string())
            .unwrap_or("-".into());
        let dr = result
            .dense_rank
            .map(|r| r.to_string())
            .unwrap_or("-".into());
        println!(
            "  doc {}: rrf_score = {:.6}  (sparse_rank={}, dense_rank={})",
            result.id, result.score, sr, dr
        );
    }

    println!("\n✅ RRF 融合完成：同时匹配\"Rust\"文本和目标向量的文档排名最高");
}
