// 基础基准测试（1-5）：CSV解析、列存储、PAX压缩、布隆过滤器、WAL

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::time::Instant;

use pks_db::storage::{
    bloom::FieldBloomFilters,
    columnar_store::{ColumnBlock, ColumnValue},
    pax_backend::wal_codec::{PaxWalEntry, PaxWalOp},
    pax_compress::{CompressConfig, compress_column, decompress_column, serialize_column},
    wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType},
};

use super::benchmark_core::BenchSuite;

// ========================================================================
// 1. CSV 解析速度
// ========================================================================

impl BenchSuite {
    pub fn bench_csv_parse(&mut self) {
        println!("\n[1/10] CSV Parsing Speed...");
        let path = "test_data_500w.txt";
        let file = fs::File::open(path).unwrap();
        let reader = BufReader::new(file);
        let start = Instant::now();
        let count = reader.lines().skip(1).take(1_000_000).count();
        self.record("CSV Parse (1M lines)", start, count, "raw line parsing");
    }
}

// ========================================================================
// 2. 列存储读写
// ========================================================================

impl BenchSuite {
    pub fn bench_columnar_store(&mut self) {
        println!("\n[2/10] Columnar Store (ColumnBlock)...");
        let n = self.data.len();

        let start = Instant::now();
        let mut block = ColumnBlock::new();
        for r in &self.data {
            block.push(ColumnValue::I64(r.age));
        }
        self.record(
            "ColumnBlock write 1M I64 (push)",
            start,
            n,
            "Plain encoding",
        );

        let start = Instant::now();
        let count = block.row_count;
        self.record(
            "ColumnBlock read 1M I64 (row_count)",
            start,
            count,
            &format!("rows={}", count),
        );

        let start = Instant::now();
        let mut name_block = ColumnBlock::new();
        for r in &self.data {
            name_block.push(ColumnValue::Str(r.name.clone()));
        }
        self.record(
            "ColumnBlock write 1M String (push)",
            start,
            n,
            "Plain encoding",
        );

        let start = Instant::now();
        block.compute_zone_map();
        self.record(
            "ZoneMap compute (1M I64)",
            start,
            1,
            "min/max/null_count/distinct",
        );
    }
}

// ========================================================================
// 3. LZ4 压缩
// ========================================================================

impl BenchSuite {
    pub fn bench_pax_compress(&mut self) {
        println!("\n[3/10] LZ4 Compression...");
        let mut block = ColumnBlock::new();
        for r in &self.data {
            block.push(ColumnValue::I64(r.age));
        }

        let start = Instant::now();
        let serialized = serialize_column(&block);
        self.record(
            "Serialize column (1M I64)",
            start,
            self.data.len(),
            &format!("{} bytes", serialized.len()),
        );

        let config = CompressConfig::embedded();
        let start = Instant::now();
        let compressed = compress_column(&block, &config);
        let comp_info = match &compressed {
            Some(c) => {
                let ratio = c.data.len() as f64 / serialized.len() as f64 * 100.0;
                format!("compressed={} bytes ratio={:.1}%", c.data.len(), ratio)
            }
            None => "not compressed (below threshold)".to_string(),
        };
        self.record("LZ4 compress (1M I64)", start, self.data.len(), &comp_info);

        if let Some(c) = compressed {
            let start = Instant::now();
            let decompressed = decompress_column(&c);
            let decomp_info = match decompressed {
                Ok(vals) => format!("values={}", vals.len()),
                Err(e) => format!("error: {}", e),
            };
            self.record(
                "LZ4 decompress (1M I64)",
                start,
                self.data.len(),
                &decomp_info,
            );
        }
    }
}

// ========================================================================
// 4. 布隆过滤器
// ========================================================================

impl BenchSuite {
    pub fn bench_bloom_filter(&mut self) {
        println!("\n[4/10] Bloom Filter...");
        let mut bloom = FieldBloomFilters::new();

        let sample: Vec<&str> = self
            .data
            .iter()
            .take(100_000)
            .map(|r| r.city.as_str())
            .collect();

        let start = Instant::now();
        for city in &sample {
            bloom.insert("city", city, 1_000_000);
        }
        self.record(
            "Bloom insert (100K strings)",
            start,
            sample.len(),
            "city field",
        );

        let start = Instant::now();
        let mut hits = 0;
        for i in 0..100_000 {
            if bloom.might_contain("city", &format!("city_{}", i)) {
                hits += 1;
            }
        }
        self.record(
            "Bloom query (100K lookups)",
            start,
            100_000,
            &format!("hits={}", hits),
        );

        let start = Instant::now();
        let mut false_pos = 0;
        for i in 0..100_000 {
            if bloom.might_contain("city", &format!("nonexist_{}", i)) {
                false_pos += 1;
            }
        }
        let fp_rate = false_pos as f64 / 100_000.0;
        self.record(
            "Bloom false positive check (100K)",
            start,
            100_000,
            &format!("FPR={:.4}% false_pos={}", fp_rate * 100.0, false_pos),
        );
    }
}

// ========================================================================
// 5. WAL 写入
// ========================================================================

impl BenchSuite {
    pub fn bench_wal(&mut self) {
        println!("\n[5/10] WAL (Write-Ahead Log)...");
        let dir = tempfile::TempDir::new().unwrap();
        let wal_path = dir.path();
        // 直接使用 GroupCommitWal（不再经 PaxWalManager 薄包装层）
        let wal = GroupCommitWal::new(WalConfig::new(wal_path.join("pax.wal"))).unwrap();

        let n = 100_000;
        let start = Instant::now();
        for i in 0..n {
            let mut fields = HashMap::new();
            fields.insert("age".to_string(), serde_json::json!(i % 100));
            fields.insert(
                "city".to_string(),
                serde_json::json!(format!("city_{}", i % 1000)),
            );
            let entry = PaxWalEntry {
                table: "bench_table".to_string(),
                key: i as i64,
                op: PaxWalOp::Insert(fields),
            };
            wal.write(WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "bench_table".to_string(),
                i as i64,
                entry.encode(),
            ))
            .unwrap();
        }
        self.record(
            "WAL append (100K ops)",
            start,
            n,
            "serde_json serialization",
        );
        drop(wal);
    }
}
