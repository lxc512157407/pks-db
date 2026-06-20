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
