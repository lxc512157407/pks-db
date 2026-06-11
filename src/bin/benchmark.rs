// PKS-DB v3.1-v3.7 Full Module Performance Benchmark
// Uses test_data_500w.txt (5M rows), tests with first 1M rows
// Output: docs/benchmark_results.md

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::time::Instant;

use pks_db::storage::{
    auto_embed::{AutoEmbedManager, DummyProvider, EmbeddingProvider},
    bloom::FieldBloomFilters,
    columnar_store::{ColumnBlock, ColumnValue, ZoneMap},
    diskann::{select_index_type, DiskAnnIndex, VamanaConfig, VectorIndexType},
    filter_optimizer::{
        filter_rows, FilterCondition, FilterGroup, FilterOptimizer, TableFilterContext,
    },
    pax_compress::{compress_column, decompress_column, serialize_column, CompressConfig},
    pax_wal::{PaxWalManager, PaxWalOp},
    value_compress::{compress as lz4_compress, decompress as lz4_decompress},
    vector::{distance, DistanceMetric},
};

// ========================================================================
// Data Loading
// ========================================================================

#[derive(Debug, Clone)]
struct TestRow {
    id: i64,
    name: String,
    score: f64,
    age: i64,
    city: String,
}

fn load_test_data(limit: usize) -> Vec<TestRow> {
    let path = "test_data_500w.txt";
    let file = fs::File::open(path).expect("test_data_500w.txt not found in current dir");
    let reader = BufReader::new(file);
    let mut rows = Vec::with_capacity(limit);
    let mut count = 0;

    for line in reader.lines().skip(1) {
        if count >= limit {
            break;
        }
        if let Ok(line) = line {
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() == 5 {
                rows.push(TestRow {
                    id: parts[0].parse().unwrap_or(0),
                    name: parts[1].to_string(),
                    score: parts[2].parse().unwrap_or(0.0),
                    age: parts[3].parse().unwrap_or(0),
                    city: parts[4].to_string(),
                });
                count += 1;
            }
        }
    }
    rows
}

// ========================================================================
// Benchmark Framework
// ========================================================================

#[derive(Debug, Clone)]
struct BenchResult {
    name: String,
    data_size: usize,
    duration_ms: u64,
    ops_per_sec: f64,
    extra_info: String,
}

struct BenchSuite {
    results: Vec<BenchResult>,
    data: Vec<TestRow>,
    total_rows: usize,
}

impl BenchSuite {
    fn new(data: Vec<TestRow>) -> Self {
        let total_rows = data.len();
        BenchSuite {
            results: Vec::new(),
            data,
            total_rows,
        }
    }

    fn record(&mut self, name: &str, start: Instant, count: usize, extra: &str) {
        let elapsed = start.elapsed().as_millis() as u64;
        let ops = if elapsed > 0 {
            count as f64 / (elapsed as f64 / 1000.0)
        } else {
            0.0
        };
        self.results.push(BenchResult {
            name: name.to_string(),
            data_size: count,
            duration_ms: elapsed,
            ops_per_sec: ops,
            extra_info: extra.to_string(),
        });
        println!(
            "  [OK] {} - {}ms ({} ops/s) {}",
            name, elapsed, ops as u64, extra
        );
    }
}

// ========================================================================
// Formatting Helpers
// ========================================================================

fn fmt_size(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}K", n / 1_000)
    } else {
        format!("{}", n)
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

// Simple random number generators (avoid external deps)
fn rand_simple() -> f32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 31)) as f32 / (1 << 30) as f32
}

fn rand_i64() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 63)) as i64
}

fn rand_f64() -> f64 {
    (rand_i64() as f64) / (i64::MAX as f64)
}

// ========================================================================
// Include impl blocks from split files
// ========================================================================

include!("bench_core_impl.rs");
include!("bench_binary_impl.rs");
include!("bench_emdb_impl.rs");
include!("bench_report_impl.rs");

// ========================================================================
// Main
// ========================================================================

fn main() {
    println!("========================================");
    println!("PKS-DB v3.7 Performance Benchmark");
    println!("========================================");

    let data = load_test_data(1_000_000);
    println!("Loaded {} rows from test_data_500w.txt", data.len());

    let mut suite = BenchSuite::new(data);

    suite.bench_csv_parse();
    suite.bench_columnar_store();
    suite.bench_pax_compress();
    suite.bench_bloom_filter();
    suite.bench_wal();
    suite.bench_filter_optimizer();
    suite.bench_row_filter();
    suite.bench_auto_embed();
    suite.bench_diskann();
    suite.bench_index_selection();

    // Binary optimization benchmarks
    suite.bench_binary_compression();
    suite.bench_vector_distance();
    suite.bench_simd_performance();
    suite.bench_gpu_distance();
    suite.bench_binary_encode_decode();

    // Compare with emdb (embedded database)
    suite.bench_emdb_comparison();

    // Ensure docs dir exists
    let _ = fs::create_dir_all("docs");
    suite.write_report("docs/benchmark_results.md");

    println!("\n========================================");
    println!("Benchmark Complete! See docs/benchmark_results.md");
    println!("========================================");
}
