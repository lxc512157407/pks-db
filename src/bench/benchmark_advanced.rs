// 高级基准测试（6-10）：过滤优化器、行级过滤、自动嵌入、DiskANN、索引选择

use std::collections::HashMap;
use std::time::Instant;

use pks_db::storage::{
    auto_embed::{AutoEmbedManager, DummyProvider},
    bloom::FieldBloomFilters,
    columnar_store::{ColumnValue, ZoneMap},
    diskann::{DiskAnnIndex, VamanaConfig, VectorIndexType, select_index_type},
    filter_optimizer::{
        FilterCondition, FilterGroup, FilterOptimizer, TableFilterContext, filter_rows,
    },
    vector::DistanceMetric,
};

use super::benchmark_core::BenchSuite;

// ========================================================================
// 6. 过滤优化器（4级联）
// ========================================================================

impl BenchSuite {
    pub fn bench_filter_optimizer(&mut self) {
        println!("\n[6/10] Filter Optimizer (4-level cascade)...");
        let num_blocks = 1000;
        let ctx = self.build_filter_context(num_blocks);
        let mut optimizer = FilterOptimizer::new();

        // 范围查询：age > 50000
        let group = FilterGroup::new().and(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::I64(50_000),
        });
        let start = Instant::now();
        let (candidates, stats) = optimizer.filter(&group, &ctx);
        self.record(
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

        // 等值查询：city = "city_500"
        let group2 = FilterGroup::new().and(FilterCondition::Eq {
            field: "city".into(),
            value: ColumnValue::Str("city_500".into()),
        });
        let start = Instant::now();
        let (c2, _) = optimizer.filter(&group2, &ctx);
        self.record(
            "FilterOpt equality query (1000 blocks)",
            start,
            1,
            &format!("candidates={}/{}", c2.len(), num_blocks),
        );

        // 三条件组合查询
        let group3 = FilterGroup::new()
            .and(FilterCondition::Gt {
                field: "age".into(),
                value: ColumnValue::I64(20_000),
            })
            .and(FilterCondition::Lt {
                field: "age".into(),
                value: ColumnValue::I64(80_000),
            })
            .and(FilterCondition::Eq {
                field: "city".into(),
                value: ColumnValue::Str("city_500".into()),
            });
        let start = Instant::now();
        let (c3, s3) = optimizer.filter(&group3, &ctx);
        self.record(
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

    /// 构建过滤器上下文
    fn build_filter_context(&self, num_blocks: usize) -> TableFilterContext {
        let mut ctx = TableFilterContext::new(num_blocks);
        for i in 0..num_blocks {
            ctx.set_block_zone_map(
                i,
                "age",
                ZoneMap {
                    min: ColumnValue::I64(i as i64 * 100),
                    max: ColumnValue::I64(i as i64 * 100 + 99),
                    null_count: 0,
                    distinct_count: 100,
                },
            );
            let mut bloom = FieldBloomFilters::new();
            bloom.insert("city", &format!("city_{}", i), 10_000);
            ctx.set_block_bloom(i, bloom);
        }
        ctx
    }
}

// ========================================================================
// 7. 行级标量过滤
// ========================================================================

impl BenchSuite {
    pub fn bench_row_filter(&mut self) {
        println!("\n[7/10] Row-level Scalar Filter (1M rows)...");
        let rows: Vec<HashMap<String, ColumnValue>> = self
            .data
            .iter()
            .map(|r| {
                let mut map = HashMap::new();
                map.insert("id".to_string(), ColumnValue::I64(r.id));
                map.insert("age".to_string(), ColumnValue::I64(r.age));
                map.insert("score".to_string(), ColumnValue::F64(r.score));
                map.insert("city".to_string(), ColumnValue::Str(r.city.clone()));
                map
            })
            .collect();

        let conditions = FilterGroup::new()
            .and(FilterCondition::Gt {
                field: "age".into(),
                value: ColumnValue::I64(500_000),
            })
            .and(FilterCondition::Eq {
                field: "city".into(),
                value: ColumnValue::Str("city_500".into()),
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
}

// ========================================================================
// 8. 自动嵌入
// ========================================================================

impl BenchSuite {
    pub fn bench_auto_embed(&mut self) {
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
            let _vec = mgr.embed(text).expect("dummy embed 应成功");
        }
        self.record(
            "Auto-Embed single (10K)",
            start,
            10_000,
            "dim=64, FNV-1a hash",
        );

        let start = Instant::now();
        let batch = mgr
            .embed_batch(&text_refs)
            .expect("dummy batch embed 应成功");
        self.record(
            "Auto-Embed batch (10K)",
            start,
            batch.len(),
            "dim=64, batch mode",
        );
    }
}

// ========================================================================
// 9. DiskANN 向量索引
// ========================================================================

impl BenchSuite {
    pub fn bench_diskann(&mut self) {
        println!("\n[9/10] DiskANN Vector Index...");
        let provider = DummyProvider::new(64);
        let vectors: Vec<(u64, Vec<f32>)> = self
            .data
            .iter()
            .take(10_000)
            .map(|r| {
                let text = format!("{}_{}", r.name, r.city);
                (
                    r.id as u64,
                    provider.embed(&text).expect("dummy embed 应成功"),
                )
            })
            .collect();

        let config = VamanaConfig::new(64, 16, 4, 1.2, DistanceMetric::Cosine);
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

        let query = &vectors[0].1;
        let start = Instant::now();
        for _ in 0..100 {
            let _results = index.search(query, 10);
        }
        let elapsed = start.elapsed().as_millis().max(1);
        self.record(
            "DiskANN search (100 queries, k=10)",
            start,
            100,
            &format!("qps={}", 100_000 / elapsed),
        );

        let start = Instant::now();
        for _ in 0..100 {
            let _results = index.search_and_rerank(query, 10, 3);
        }
        self.record(
            "DiskANN search+rerank (100 queries)",
            start,
            100,
            "over_sample=3",
        );
    }
}

// ========================================================================
// 10. 自适应索引选择
// ========================================================================

impl BenchSuite {
    pub fn bench_index_selection(&mut self) {
        println!("\n[10/10] Adaptive Index Selection...");
        let sizes = [
            1_000,
            10_000,
            100_000,
            500_000,
            1_000_000,
            5_000_000,
            10_000_000,
            100_000_000,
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
        self.record(
            "Index selection (8 sizes)",
            Instant::now(),
            sizes.len(),
            &info,
        );
    }
}
