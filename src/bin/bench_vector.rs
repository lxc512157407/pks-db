//! PKS-DB 嵌入式向量数据库全功能基准测试。
//!
//! 具体 benchmark 实现拆分在 `bench_vector/` 目录，入口文件只保留共享类型、工具函数和调度流程。

use std::fs;
use std::io::{BufRead, BufReader};
use std::time::Instant;

use pks_db::storage::bm25::TextPostingIndex;
use pks_db::storage::vector::{
    load_store, save_store, DistanceMetric, SqCodec, SqConfig, VectorStore,
};
use pks_db::PksDb;

#[path = "bench_vector/core_benches.rs"]
mod core_benches;
#[path = "bench_vector/extended_benches.rs"]
mod extended_benches;
#[path = "bench_vector/report.rs"]
mod report;

#[derive(Debug, Clone)]
struct TestRow {
    key: i64,
    id: i64,
    name: String,
    score: f64,
}

fn load_test_data() -> Vec<TestRow> {
    let path = "test_data_10w.json";
    let file = fs::File::open(path).unwrap_or_else(|e| {
        panic!("找不到 {}: {}", path, e);
    });
    let reader = BufReader::new(file);
    let mut rows = Vec::new();

    for line in reader.lines().map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
            rows.push(TestRow {
                key: v["key"].as_i64().unwrap_or(0),
                id: v["id"].as_i64().unwrap_or(0),
                name: v["name"].as_str().unwrap_or("").to_string(),
                score: v["score"].as_f64().unwrap_or(0.0),
            });
        }
    }
    rows
}

fn generate_vector(key: i64, dim: usize) -> Vec<f32> {
    let mut vec = Vec::with_capacity(dim);
    let mut seed = (key as u64).wrapping_mul(0x9E3779B97F4A7C15);
    for _ in 0..dim {
        seed ^= seed >> 17;
        seed = seed.wrapping_mul(0x2545F4914F6CDD1D);
        seed ^= seed >> 31;
        let val = (seed >> 11) as f32 / (1u32 << 21) as f32 - 1.0;
        vec.push(val);
    }

    let norm: f32 = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        vec.iter_mut().for_each(|v| *v /= norm);
    }
    vec
}

#[derive(Debug, Clone)]
struct BenchResult {
    name: String,
    data_size: usize,
    duration_us: u64,
    ops_per_sec: f64,
    extra: String,
}

struct BenchSuite {
    results: Vec<BenchResult>,
    rows: Vec<TestRow>,
    dim: usize,
    insert_store: Option<VectorStore>,
}

impl BenchSuite {
    fn new(rows: Vec<TestRow>, dim: usize) -> Self {
        println!("加载 {} 条测试数据, 向量维度: {}", rows.len(), dim);
        Self {
            results: Vec::new(),
            rows,
            dim,
            insert_store: None,
        }
    }

    fn record(&mut self, name: &str, start: Instant, count: usize, extra: &str) {
        let us = start.elapsed().as_micros() as u64;
        let ops = if us > 0 {
            count as f64 / (us as f64 / 1_000_000.0)
        } else {
            0.0
        };
        self.results.push(BenchResult {
            name: name.to_string(),
            data_size: count,
            duration_us: us,
            ops_per_sec: ops,
            extra: extra.to_string(),
        });
        println!(
            "  [OK] {:50} {:>8.1}ms  {:>10} ops/s  {}",
            name,
            us as f64 / 1000.0,
            fmt_ops(ops),
            extra
        );
    }

    fn record_ms(&mut self, name: &str, start: Instant, count: usize, extra: &str) {
        let us = start.elapsed().as_micros() as u64;
        let ops = if us > 0 {
            count as f64 / (us as f64 / 1_000_000.0)
        } else {
            0.0
        };
        self.results.push(BenchResult {
            name: name.to_string(),
            data_size: count,
            duration_us: us,
            ops_per_sec: ops,
            extra: extra.to_string(),
        });
        println!(
            "  [OK] {:50} {:>8.1}ms  {}",
            name,
            us as f64 / 1000.0,
            extra
        );
    }
}

fn fmt_ops(ops: f64) -> String {
    if ops >= 1_000_000.0 {
        format!("{:.1}M", ops / 1_000_000.0)
    } else if ops >= 1_000.0 {
        format!("{:.1}K", ops / 1_000.0)
    } else {
        format!("{:.0}", ops)
    }
}

fn fmt_bytes(n: usize) -> String {
    if n >= 1_048_576 {
        format!("{:.1}MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{:.1}KB", n as f64 / 1024.0)
    } else {
        format!("{}B", n)
    }
}

fn fmt_size(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}K", n / 1_000)
    } else {
        format!("{}", n)
    }
}

fn chrono_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("系统时间应晚于 UNIX_EPOCH")
        .as_secs();
    let day = secs / 86400;
    let hour = (secs % 86400) / 3600;
    let min = (secs % 3600) / 60;
    format!(
        "2026-{:02}-{:02} {:02}:{:02}",
        day % 365 + 1,
        day % 30 + 1,
        (hour + 8) % 24,
        min
    )
}

fn main() {
    println!("============================================================");
    println!("  PKS-DB 嵌入式向量数据库全功能基准测试");
    println!("============================================================\n");

    let rows = load_test_data();
    println!("加载 {} 条测试数据\n", rows.len());

    let mut suite = BenchSuite::new(rows, 128);
    suite.bench_json_parse();
    suite.bench_engine_comparison();
    suite.bench_vector_insert();
    suite.bench_vector_search();
    suite.bench_distance_metrics();
    suite.bench_metadata_filter();
    suite.bench_range_search();
    suite.bench_dedup();
    suite.bench_multi_vector_field();
    suite.bench_sq_compress();
    suite.bench_compact();
    suite.bench_bm25();
    suite.bench_hybrid_search();
    suite.bench_persist();
    suite.bench_concurrent();
    suite.bench_memory();

    let _ = fs::create_dir_all("docs");
    suite.write_report("docs/benchmark_vector_results.md");

    println!("\n============================================================");
    println!("  测试完成！报告已写入 docs/benchmark_vector_results.md");
    println!("============================================================");
}
