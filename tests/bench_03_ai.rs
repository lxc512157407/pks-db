/// PKS-DB 标准性能基准测试 - 第三部分：AI 原生能力
/// HNSW 向量搜索 / BM25 全文检索 / Agent Memory
use pks_db::engine::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bm25::TextPostingIndex;
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};
use serde_json::json;
use std::time::Instant;

fn random_vector(dim: usize, seed: usize) -> Vec<f32> {
    (0..dim)
        .map(|j| ((seed * 1337 + j * 7919) as f32).sin() * 0.5)
        .collect()
}

// ========== HNSW 向量搜索 ==========
#[test]
#[ignore = "性能基准：cargo test --release --test bench_03_ai -- --ignored，详见 bench.md"]
fn test_benchmark_hnsw() {
    let dims = 64;
    let row_counts = [1_000, 5_000, 10_000];
    let sep = "=".repeat(70);

    println!("\n{}", sep);
    println!("       AI 原生能力 - HNSW 向量搜索性能测试");
    println!("{}", sep);

    for &count in &row_counts {
        println!("\n--- HNSW dim={} count={} ---", dims, count);

        let mut index = HnswIndex::new(HnswConfig {
            dim: dims,
            m: 16,
            m0: 32,
            ef_construction: 200,
            ef_search: 100,
            level_mult: 1.0 / 16f64.ln(),
            pq_m: 0,
            metric: DistanceMetric::Cosine,
            search_patience: 5,
        });

        // Insert
        let start = Instant::now();
        for i in 0..count {
            let vec = random_vector(dims, i);
            index.insert(i as u64, vec);
        }
        let insert_time = start.elapsed();
        let ins_rate = count as f64 / insert_time.as_secs_f64();

        // Search top-10
        let search_count = 100;
        let start = Instant::now();
        for i in 0..search_count {
            let query = random_vector(dims, i + 99999);
            let _ = index.search(&query, 10);
        }
        let search_time = start.elapsed();
        let search_rate = search_count as f64 / search_time.as_secs_f64();
        let latency_us = search_time.as_micros() as f64 / search_count as f64;

        println!(
            "  Insert: {:>10}  {:>10.0} 条/秒  ({:.1} us/op)",
            format!("{:.2?}", insert_time),
            ins_rate,
            insert_time.as_micros() as f64 / count as f64
        );
        println!(
            "  Search: {:>10}  {:>10.0} 次/秒  ({:.1} us/op)  top-10",
            format!("{:.2?}", search_time),
            search_rate,
            latency_us
        );
    }

    println!("\n{}", sep);
}

// ========== BM25 全文检索 ==========
#[test]
fn test_benchmark_bm25() {
    let doc_counts = [1_000, 5_000];
    let sep = "=".repeat(70);

    println!("\n{}", sep);
    println!("       AI 原生能力 - BM25 全文检索性能测试");
    println!("{}", sep);

    for &count in &doc_counts {
        println!("\n--- BM25 count={} ---", count);

        let mut index = TextPostingIndex::new();

        // Insert
        let start = Instant::now();
        for i in 0..count {
            let text = format!(
                "这是第{}篇文章，关于人工智能和机器学习的内容，包含关键词{}和技术分析",
                i,
                i % 100
            );
            index.insert_doc(i as u64, &text);
        }
        let insert_time = start.elapsed();
        let ins_rate = count as f64 / insert_time.as_secs_f64();

        // Search
        let search_count = 100;
        let start = Instant::now();
        for i in 0..search_count {
            let query = format!("人工智能 技术 关键词{}", i % 10);
            let _ = index.search(&query, 10);
        }
        let search_time = start.elapsed();
        let search_rate = search_count as f64 / search_time.as_secs_f64();
        let latency_us = search_time.as_micros() as f64 / search_count as f64;

        println!(
            "  Insert: {:>10}  {:>10.0} 条/秒  ({:.1} us/op)",
            format!("{:.2?}", insert_time),
            ins_rate,
            insert_time.as_micros() as f64 / count as f64
        );
        println!(
            "  Search: {:>10}  {:>10.0} 次/秒  ({:.1} us/op)  top-10",
            format!("{:.2?}", search_time),
            search_rate,
            latency_us
        );
    }

    println!("\n{}", sep);
}

// ========== Agent Memory ==========
#[test]
fn test_benchmark_agent_memory() {
    let memory_count = 1_000;
    let sep = "=".repeat(70);

    println!("\n{}", sep);
    println!("       AI 原生能力 - Agent Memory 性能测试");
    println!("{}", sep);

    let db = PksDb::open_memory().unwrap();

    // DSQP Remember
    println!("\n--- Remember ({}条) ---", memory_count);
    let start = Instant::now();
    for i in 0..memory_count {
        let req = DsqpRequest {
            operation: DsqpOperation::Remember,
            table: "memory".into(),
            data: json!({
                "content": format!("记忆内容{}：用户在{}问了关于{}的问题", i, i % 24, i % 50),
                "type": if i % 10 == 0 { "long_term" } else { "short_term" },
            }),
            ..Default::default()
        };
        let _ = db.execute(&req);
    }
    let remember_time = start.elapsed();
    let remember_rate = memory_count as f64 / remember_time.as_secs_f64();
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} 条/秒  ({:.1} us/op)",
        format!("{:.2?}", remember_time),
        remember_rate,
        remember_time.as_micros() as f64 / memory_count as f64
    );

    // DSQP Recall
    let recall_count = 100;
    println!("\n--- Recall ({}次) ---", recall_count);
    let start = Instant::now();
    for i in 0..recall_count {
        let req = DsqpRequest {
            operation: DsqpOperation::Recall,
            table: "memory".into(),
            query_text: Some(format!("用户问了关于{}的问题", i % 50)),
            ..Default::default()
        };
        let _ = db.execute(&req);
    }
    let recall_time = start.elapsed();
    let recall_rate = recall_count as f64 / recall_time.as_secs_f64();
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} 次/秒  ({:.1} us/op)",
        format!("{:.2?}", recall_time),
        recall_rate,
        recall_time.as_micros() as f64 / recall_count as f64
    );

    println!("\n{}", sep);
}
