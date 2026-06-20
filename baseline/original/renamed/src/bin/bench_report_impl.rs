// Report generation method for BenchSuite

impl BenchSuite {
    // Write benchmark report to markdown file
    fn write_report(&self, path: &str) {
        let mut f = fs::File::create(path).unwrap();

        write_report_header(&mut f, self.total_rows);
        write_report_data_rows(&mut f, &self.results);
        write_report_summary(&mut f, &self.results);

        println!("\nReport written to: {}", path);
    }
}

// Helper: write report header and table header
fn write_report_header(f: &mut fs::File, total_rows: usize) {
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
}

// Helper: write data rows
fn write_report_data_rows(f: &mut fs::File, results: &[BenchResult]) {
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
}

// Helper: write summary statistics and module coverage
fn write_report_summary(f: &mut fs::File, results: &[BenchResult]) {
    writeln!(f).unwrap();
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
