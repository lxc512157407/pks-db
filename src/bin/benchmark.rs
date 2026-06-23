// PKS-DB v3.7 binary optimization benchmark.
//
// 完整模块 benchmark 已迁移到 src/bench/benchmark_*.rs；此历史 bin 只保留仍被调用的二进制优化测试。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::time::Instant;

use pks_db::storage::{
    value_compress::{compress as lz4_compress, decompress as lz4_decompress},
    vector::{distance, DistanceMetric},
};

#[derive(Debug, Clone)]
struct TestRow;

fn load_test_data(limit: usize) -> Vec<TestRow> {
    let path = "test_data_500w.txt";
    let file = fs::File::open(path).expect("test_data_500w.txt not found in current dir");
    let reader = BufReader::new(file);
    reader
        .lines()
        .skip(1)
        .take(limit)
        .map(|_| TestRow)
        .collect()
}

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
    total_rows: usize,
}

impl BenchSuite {
    fn new(data: Vec<TestRow>) -> Self {
        let total_rows = data.len();
        BenchSuite {
            results: Vec::new(),
            total_rows,
        }
    }

    fn record(&mut self, name: &str, start: Instant, count: usize, extra: &str) {
        // L31 修复：亚毫秒操作用 nanos 避免 0 elapsed
        let elapsed_nanos = start.elapsed().as_nanos() as u64;
        let elapsed = elapsed_nanos / 1_000_000; // 保留毫秒用于显示
        let ops = if elapsed_nanos > 0 {
            // 用纳秒精度计算 ops/s
            count as f64 * 1_000_000_000.0 / elapsed_nanos as f64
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

fn rand_simple() -> f32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("系统时间应晚于 UNIX_EPOCH")
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 31)) as f32 / (1 << 30) as f32
}

fn rand_i64() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("系统时间应晚于 UNIX_EPOCH")
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 63)) as i64
}

fn rand_f64() -> f64 {
    (rand_i64() as f64) / (i64::MAX as f64)
}

include!("../bench/bench_binary_impl.rs");
include!("../bench/bench_report_impl.rs");

fn main() {
    println!("========================================");
    println!("PKS-DB v3.7 Performance Benchmark");
    println!("========================================");

    let data = load_test_data(1_000_000);
    println!("Loaded {} rows from test_data_500w.txt", data.len());

    let mut suite = BenchSuite::new(data);
    suite.bench_binary_compression();
    suite.bench_vector_distance();
    suite.bench_simd_performance();
    suite.bench_gpu_distance();
    suite.bench_binary_encode_decode();

    let _ = fs::create_dir_all("docs");
    suite.write_report("docs/benchmark_results.md");

    println!("\n========================================");
    println!("Benchmark Complete! See docs/benchmark_results.md");
    println!("========================================");
}
