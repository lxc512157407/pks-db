// Core benchmark methods (bench 1-10) for BenchSuite

impl BenchSuite {
    // 1. CSV Parse
    fn bench_csv_parse(&mut self) {
        println!("\n[1/10] CSV Parsing Speed...");
        let path = "test_data_500w.txt";
        let file = fs::File::open(path).unwrap();
        let reader = BufReader::new(file);
        let start = Instant::now();
        let count = reader.lines().skip(1).take(1_000_000).count();
        self.record("CSV Parse (1M lines)", start, count, "raw line parsing");
    }

    // 2. ColumnBlock write/read
    fn bench_columnar_store(&mut self) {
        println!("\n[2/10] Columnar Store (ColumnBlock)...");
        let n = self.data.len();

        let start = Instant::now();
        let mut block = ColumnBlock::new();
        for r in &self.data {
            block.push(ColumnValue::Int64(r.age));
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
            name_block.push(ColumnValue::String(r.name.clone()));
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

    // 3. LZ4 Compression
    fn bench_pax_compress(&mut self) {
        println!("\n[3/10] LZ4 Compression...");
        let mut block = ColumnBlock::new();
        for r in &self.data {
            block.push(ColumnValue::Int64(r.age));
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

    // 4. Bloom Filter
    fn bench_bloom_filter(&mut self) {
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

    // 5. WAL Write
    fn bench_wal(&mut self) {
        println!("\n[5/10] WAL (Write-Ahead Log)...");
        let dir = tempfile::TempDir::new().unwrap();
        let wal_path = dir.path();

        let wal = PaxWalManager::new_with_wal(wal_path).unwrap();

        let n = 100_000;
        let start = Instant::now();
        for i in 0..n {
            let mut fields = HashMap::new();
            fields.insert("age".to_string(), serde_json::json!(i % 100));
            fields.insert(
                "city".to_string(),
                serde_json::json!(format!("city_{}", i % 1000)),
            );
            wal.wal_append("bench_table", i as i64, PaxWalOp::Insert(fields))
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

    // 6. Filter Optimizer (4-level cascade)
    fn bench_filter_optimizer(&mut self) {
        println!("\n[6/10] Filter Optimizer (4-level cascade)...");
        let (ctx, num_blocks) = build_filter_context();
        let mut optimizer = FilterOptimizer::new();

        bench_filter_range(&mut optimizer, &ctx, num_blocks, self);
        bench_filter_equality(&mut optimizer, &ctx, num_blocks, self);
        bench_filter_combined(&mut optimizer, &ctx, num_blocks, self);
    }

    // 7. Row-level Scalar Filter
    fn bench_row_filter(&mut self) {
        println!("\n[7/10] Row-level Scalar Filter (1M rows)...");
        let rows = build_row_filter_data(&self.data);

        let conditions = FilterGroup::new()
            .and(FilterCondition::Gt {
                field: "age".into(),
                value: ColumnValue::Int64(500_000),
            })
            .and(FilterCondition::Eq {
                field: "city".into(),
                value: ColumnValue::String("city_500".into()),
            });

        let start = Instant::now();
        let matched = filter_rows(&rows, &conditions);
        self.record(
            "Scalar filter (1M rows, 2 cond)",
            start,
            self.data.len(),
            &format!("matched={}", matched.len()),
        );
    }

    // 8. Auto-Embedding
    fn bench_auto_embed(&mut self) {
        println!("\n[8/10] Auto-Embedding...");
        let texts: Vec<String> = self
            .data
            .iter()
            .take(10_000)
            .map(|r| format!("user {} from city {} score {}", r.name, r.city, r.score))
            .collect();
        let text_refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();

        let mgr = AutoEmbedManager::new_dummy(64);

        let start = Instant::now();
        for text in &text_refs {
            let _vec = mgr.embed(text);
        }
        self.record(
            "Auto-Embed single (10K)",
            start,
            10_000,
            "dim=64, FNV-1a hash",
        );

        let start = Instant::now();
        let batch = mgr.embed_batch(&text_refs);
        self.record(
            "Auto-Embed batch (10K)",
            start,
            batch.len(),
            "dim=64, batch mode",
        );
    }

    // 9. DiskANN
    fn bench_diskann(&mut self) {
        println!("\n[9/10] DiskANN Vector Index...");
        let provider = DummyProvider::new(64);
        let vectors: Vec<(u64, Vec<f32>)> = self
            .data
            .iter()
            .take(10_000)
            .map(|r| {
                let text = format!("{}_{}", r.name, r.city);
                (r.id as u64, provider.embed(&text))
            })
            .collect();

        let config = VamanaConfig::new(
            64,
            16,
            4,
            1.2,
            pks_db::storage::vector::DistanceMetric::Cosine,
        );
        let mut index = DiskAnnIndex::new_in_memory(config);

        let start = Instant::now();
        index.build(&vectors);
        self.record(
            "DiskANN build (10K, dim=64)",
            start,
            10_000,
            &format!(
                "memory={:.1}KB compression={:.1}:1",
                index.memory_usage() as f64 / 1024.0,
                index.compression_ratio()
            ),
        );

        bench_diskann_search(&mut index, &vectors, self);
    }

    // 10. Index Selection
    fn bench_index_selection(&mut self) {
        println!("\n[10/10] Adaptive Index Selection...");
        let sizes = [
            1_000, 10_000, 100_000, 500_000, 1_000_000, 5_000_000, 10_000_000, 100_000_000,
        ];
        let mut info = String::new();
        for &n in &sizes {
            let t = select_index_type(n);
            let name = match t {
                VectorIndexType::BruteForce => "BruteForce",
                VectorIndexType::Hnsw => "HNSW",
                VectorIndexType::DiskAnn => "DiskANN",
            };
            info.push_str(&format!("{}->{} ", n, name));
        }
        self.record("Index selection (8 sizes)", Instant::now(), sizes.len(), &info);
    }
}

// Helper: build filter context for bench_filter_optimizer
fn build_filter_context() -> (TableFilterContext, usize) {
    let num_blocks = 1000;
    let mut ctx = TableFilterContext::new(num_blocks);

    for i in 0..num_blocks {
        ctx.set_block_zone_map(
            i,
            "age",
            ZoneMap {
                min: ColumnValue::Int64(i as i64 * 100),
                max: ColumnValue::Int64(i as i64 * 100 + 99),
                null_count: 0,
                distinct_count: 100,
            },
        );
        let mut bloom = FieldBloomFilters::new();
        bloom.insert("city", &format!("city_{}", i), 10_000);
        ctx.set_block_bloom(i, bloom);
    }
    (ctx, num_blocks)
}

// Helper: range query benchmark
fn bench_filter_range(
    optimizer: &mut FilterOptimizer,
    ctx: &TableFilterContext,
    num_blocks: usize,
    suite: &mut BenchSuite,
) {
    let group = FilterGroup::new().and(FilterCondition::Gt {
        field: "age".into(),
        value: ColumnValue::Int64(50_000),
    });
    let start = Instant::now();
    let (candidates, stats) = optimizer.filter(&group, ctx);
    suite.record(
        "FilterOpt range query (1000 blocks)",
        start,
        1,
        &format!(
            "pruned={}/{} candidates={} rate={:.1}%",
            num_blocks - candidates.len(),
            num_blocks,
            candidates.len(),
            stats.pruning_rate() * 100.0
        ),
    );
}

// Helper: equality query benchmark
fn bench_filter_equality(
    optimizer: &mut FilterOptimizer,
    ctx: &TableFilterContext,
    num_blocks: usize,
    suite: &mut BenchSuite,
) {
    let group2 = FilterGroup::new().and(FilterCondition::Eq {
        field: "city".into(),
        value: ColumnValue::String("city_500".into()),
    });
    let start = Instant::now();
    let (c2, _) = optimizer.filter(&group2, ctx);
    suite.record(
        "FilterOpt equality query (1000 blocks)",
        start,
        1,
        &format!("candidates={}/{}", c2.len(), num_blocks),
    );
}

// Helper: 3-condition combined benchmark
fn bench_filter_combined(
    optimizer: &mut FilterOptimizer,
    ctx: &TableFilterContext,
    _num_blocks: usize,
    suite: &mut BenchSuite,
) {
    let group3 = FilterGroup::new()
        .and(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::Int64(20_000),
        })
        .and(FilterCondition::Lt {
            field: "age".into(),
            value: ColumnValue::Int64(80_000),
        })
        .and(FilterCondition::Eq {
            field: "city".into(),
            value: ColumnValue::String("city_500".into()),
        });
    let start = Instant::now();
    let (c3, s3) = optimizer.filter(&group3, ctx);
    suite.record(
        "FilterOpt 3-cond combined (1000 blocks)",
        start,
        1,
        &format!(
            "pruning_rate={:.1}% candidates={}",
            s3.pruning_rate() * 100.0,
            c3.len()
        ),
    );
}

// Helper: build row data for bench_row_filter
fn build_row_filter_data(data: &[TestRow]) -> Vec<HashMap<String, ColumnValue>> {
    data.iter()
        .map(|r| {
            let mut map = HashMap::new();
            map.insert("id".to_string(), ColumnValue::Int64(r.id));
            map.insert("age".to_string(), ColumnValue::Int64(r.age));
            map.insert("score".to_string(), ColumnValue::Float64(r.score));
            map.insert("city".to_string(), ColumnValue::String(r.city.clone()));
            map
        })
        .collect()
}

// Helper: DiskANN search + rerank benchmarks
fn bench_diskann_search(
    index: &mut DiskAnnIndex,
    vectors: &[(u64, Vec<f32>)],
    suite: &mut BenchSuite,
) {
    let query = &vectors[0].1;

    let start = Instant::now();
    for _ in 0..100 {
        let _results = index.search(query, 10);
    }
    let elapsed = start.elapsed().as_millis().max(1);
    suite.record(
        "DiskANN search (100 queries, k=10)",
        start,
        100,
        &format!("qps={}", 100_000 / elapsed),
    );

    let start = Instant::now();
    for _ in 0..100 {
        let _results = index.search_and_rerank(query, 10, 3);
    }
    suite.record(
        "DiskANN search+rerank (100 queries)",
        start,
        100,
        "over_sample=3",
    );
}
