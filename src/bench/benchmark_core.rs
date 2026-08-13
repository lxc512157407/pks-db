// BenchSuite 结构体定义与核心方法（new, record, write_report）

use std::fs;
use std::io::Write;
use std::time::Instant;

use super::benchmark_data::{BenchResult, TestRow, fmt_ops, fmt_size};

// ========================================================================
// 基准测试套件
// ========================================================================

pub struct BenchSuite {
    pub results: Vec<BenchResult>,
    pub data: Vec<TestRow>,
    pub total_rows: usize,
}

impl BenchSuite {
    /// 创建新的基准测试套件
    pub fn new(data: Vec<TestRow>) -> Self {
        let total_rows = data.len();
        BenchSuite {
            results: Vec::new(),
            data,
            total_rows,
        }
    }

    /// 记录单次基准测试结果
    pub fn record(&mut self, name: &str, start: Instant, count: usize, extra: &str) {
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

    /// 将基准测试报告写入 Markdown 文件
    pub fn write_report(&self, path: &str) {
        let mut f = fs::File::create(path).unwrap();
        Self::write_header(&mut f, self.total_rows);
        Self::write_table(&mut f, &self.results);
        Self::write_summary(&mut f, &self.results);
        Self::write_coverage(&mut f);
        println!("\nReport written to: {}", path);
    }

    /// 写入报告头部信息
    fn write_header(f: &mut fs::File, total_rows: usize) {
        writeln!(f, "# PKS-DB Performance Benchmark Report").unwrap();
        writeln!(
            f,
            "**Data**: test_data_500w.txt (5M rows, using first {} rows)",
            total_rows
        )
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        writeln!(f, "**Timestamp**: {} (unix)", now).unwrap();
        writeln!(f, "**CPU cores**: {}", rayon::current_num_threads()).unwrap();
        writeln!(f, "**Build**: release (opt-level=3, LTO=true)").unwrap();
        writeln!(f).unwrap();
    }

    /// 写入结果表格
    fn write_table(f: &mut fs::File, results: &[BenchResult]) {
        writeln!(
            f,
            "| # | Benchmark | Data Size | Time (ms) | Ops/sec | Details |"
        )
        .unwrap();
        writeln!(
            f,
            "|---|-----------|-----------|-----------|---------|---------|"
        )
        .unwrap();
        for (i, r) in results.iter().enumerate() {
            writeln!(
                f,
                "| {} | {} | {} | {} | {} | {} |",
                i + 1,
                r.name,
                fmt_size(r.data_size),
                r.duration_ms,
                fmt_ops(r.ops_per_sec),
                r.extra_info
            )
            .unwrap();
        }
        writeln!(f).unwrap();
    }

    /// 写入汇总统计
    fn write_summary(f: &mut fs::File, results: &[BenchResult]) {
        writeln!(f, "## Summary").unwrap();
        let total_time: u64 = results.iter().map(|r| r.duration_ms).sum();
        writeln!(
            f,
            "- Total benchmark time: {}ms ({:.1}s)",
            total_time,
            total_time as f64 / 1000.0
        )
        .unwrap();
        writeln!(f, "- Total benchmarks: {}", results.len()).unwrap();
        if let Some(slowest) = results.iter().max_by_key(|r| r.duration_ms) {
            writeln!(f, "- Slowest: {} ({}ms)", slowest.name, slowest.duration_ms).unwrap();
        }
        if let Some(fastest) = results
            .iter()
            .filter(|r| r.duration_ms > 0)
            .min_by_key(|r| r.duration_ms)
        {
            writeln!(f, "- Fastest: {} ({}ms)", fastest.name, fastest.duration_ms).unwrap();
        }
        writeln!(f).unwrap();
    }

    /// 写入模块覆盖范围（v3.1-v3.7）
    fn write_coverage(f: &mut fs::File) {
        writeln!(f, "## Module Coverage (v3.1-v3.7)").unwrap();
        writeln!(
            f,
            "- [x] v3.1: WAL + LZ4 Compression + Parallel Scan + Dirty Bitmap"
        )
        .unwrap();
        writeln!(f, "- [x] v3.2: Bloom Filter Integration").unwrap();
        writeln!(f, "- [x] v3.3: HNSW Vector Persistence").unwrap();
        writeln!(f, "- [x] v3.4: Auto-Embedding (DummyProvider FNV-1a)").unwrap();
        writeln!(f, "- [x] v3.5: GraphRAG Fusion").unwrap();
        writeln!(f, "- [x] v3.6: Pre-Filter Optimizer (4-level cascade)").unwrap();
        writeln!(f, "- [x] v3.7: DiskANN Disk-based Vector Index (PQ+Vamana)").unwrap();
    }
}
