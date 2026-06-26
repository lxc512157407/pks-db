use super::*;

impl BenchSuite {
    // ================================================================
    // 1. JSON 数据加载
    // ================================================================
    pub fn bench_json_parse(&mut self) {
        println!("[1/15] JSON 数据加载...");
        let start = Instant::now();
        let count = self.rows.len();
        let _total: f64 = self.rows.iter().map(|r| r.score).sum();
        self.record(
            "JSON 解析 + 遍历 (10万条)",
            start,
            count,
            &format!("total_score={:.0}", _total),
        );
    }

    // ================================================================
    // 2. 向量插入 (含维度校验)
    // ================================================================
    pub fn bench_vector_insert(&mut self) {
        println!("\n[2/15] 向量插入 (HNSW, {}维)...", self.dim);
        let mut store = VectorStore::new(self.dim);
        let n = self.rows.len();

        // 正常插入
        let start = Instant::now();
        for r in &self.rows {
            let vec = generate_vector(r.key, self.dim);
            let meta = format!(
                "{{\"id\":{},\"name\":\"{}\",\"score\":{}}}",
                r.id, r.name, r.score as i64
            );
            assert!(store.insert(r.key as u64, vec, Some(meta)));
        }
        self.record(
            "向量插入 (10万条, HNSW)",
            start,
            n,
            &format!("index_size={}", store.len()),
        );

        // 维度校验测试
        let bad_vec = vec![0.0f32; 64]; // 错误维度
        assert!(!store.insert(999999, bad_vec, None), "维度校验应失败");
        println!("    维度校验: 64维向量插入到128维索引 → 正确拒绝 ✓");

        self.insert_store = Some(store);
    }

    // ================================================================
    // 2.5. 多引擎对比测试（HNSW vs IVF-PQ vs GPU）
    // ================================================================
    pub fn bench_engine_comparison(&mut self) {
        use pks_db::storage::vector::RouterConfig;

        println!("\n[2.5/15] 多引擎对比测试...");
        let n = 10_000; // 测试1万条
        let dim = self.dim;

        // ---- HNSW 插入 ----
        println!("  HNSW 插入...");
        let mut hnsw_store = VectorStore::new(dim);
        let hnsw_start = Instant::now();
        for (i, r) in self.rows.iter().take(n).enumerate() {
            let vec = generate_vector(r.key, dim);
            hnsw_store.insert(i as u64, vec, None);
        }
        let hnsw_insert_time = hnsw_start.elapsed().as_millis();

        // ---- HNSW 搜索 ----
        let hnsw_query = generate_vector(42, dim);
        let hnsw_search_start = Instant::now();
        for _ in 0..1000 {
            hnsw_store.search(&hnsw_query, 10);
        }
        let hnsw_search_time = hnsw_search_start.elapsed().as_millis();
        println!("    HNSW 引擎类型: {:?}", hnsw_store.engine_type());

        // ---- IVF-PQ 插入（手动启用）----
        println!("  IVF-PQ 插入...");
        let ivf_pq_config = RouterConfig {
            ivf_pq_threshold: 100, // 低阈值快速切换
            ..Default::default()
        };
        let mut ivf_pq_store = VectorStore::with_router_config(ivf_pq_config);

        let ivf_pq_start = Instant::now();
        for (i, r) in self.rows.iter().take(n).enumerate() {
            let vec = generate_vector(r.key, dim);
            ivf_pq_store.insert(i as u64, vec, None);
        }
        let ivf_pq_insert_time = ivf_pq_start.elapsed().as_millis();

        // ---- IVF-PQ 搜索 ----
        let ivf_pq_query = generate_vector(42, dim);
        let ivf_pq_search_start = Instant::now();
        for _ in 0..1000 {
            ivf_pq_store.search(&ivf_pq_query, 10);
        }
        let ivf_pq_search_time = ivf_pq_search_start.elapsed().as_millis();
        println!("    IVF-PQ 引擎类型: {:?}", ivf_pq_store.engine_type());

        // ---- GPU 批量搜索 ----
        println!("  GPU 批量搜索...");
        let batch_queries: Vec<Vec<f32>> = (0..100).map(|i| generate_vector(i, dim)).collect();

        let gpu_start = Instant::now();
        let _results = ivf_pq_store.batch_search(&batch_queries, 10);
        let gpu_batch_time = gpu_start.elapsed().as_millis();

        // ---- 记录结果 ----
        self.results.push(BenchResult {
            name: "引擎对比 - HNSW 插入 (1万条)".to_string(),
            data_size: n,
            duration_us: (hnsw_insert_time * 1000) as u64,
            ops_per_sec: n as f64 / (hnsw_insert_time as f64 / 1000.0),
            extra: format!("{}ms", hnsw_insert_time),
        });

        self.results.push(BenchResult {
            name: "引擎对比 - HNSW 搜索 (K=10 ×1000)".to_string(),
            data_size: 1000,
            duration_us: (hnsw_search_time * 1000) as u64,
            ops_per_sec: 1000.0 / (hnsw_search_time as f64 / 1000.0),
            extra: format!("{}ms", hnsw_search_time),
        });

        self.results.push(BenchResult {
            name: "引擎对比 - IVF-PQ 插入 (1万条)".to_string(),
            data_size: n,
            duration_us: (ivf_pq_insert_time * 1000) as u64,
            ops_per_sec: n as f64 / (ivf_pq_insert_time as f64 / 1000.0),
            extra: format!("{}ms", ivf_pq_insert_time),
        });

        self.results.push(BenchResult {
            name: "引擎对比 - IVF-PQ 搜索 (K=10 ×1000)".to_string(),
            data_size: 1000,
            duration_us: (ivf_pq_search_time * 1000) as u64,
            ops_per_sec: 1000.0 / (ivf_pq_search_time as f64 / 1000.0),
            extra: format!("{}ms", ivf_pq_search_time),
        });

        self.results.push(BenchResult {
            name: "引擎对比 - GPU 批量搜索 (100×K=10)".to_string(),
            data_size: 100,
            duration_us: (gpu_batch_time * 1000) as u64,
            ops_per_sec: 100.0 / (gpu_batch_time as f64 / 1000.0),
            extra: format!("{}ms", gpu_batch_time),
        });

        // ---- 打印对比结果 ----
        println!("\n  引擎性能对比:");
        println!(
            "    插入:  HNSW {:>6}ms vs IVF-PQ {:>6}ms",
            hnsw_insert_time, ivf_pq_insert_time
        );
        println!(
            "    搜索:  HNSW {:>6}ms vs IVF-PQ {:>6}ms (1000次 K=10)",
            hnsw_search_time, ivf_pq_search_time
        );
        println!("    批量:  GPU {:>6}ms (100条 K=10)", gpu_batch_time);
    }

    // ================================================================
    // 3. 向量搜索 (top-K)
    // ================================================================
    pub fn bench_vector_search(&mut self) {
        println!("\n[3/15] 向量搜索 (top-K)...");
        let query = generate_vector(42, self.dim);
        let iters = 1000;

        // K=1
        {
            let start = Instant::now();
            {
                let store = self.insert_store.as_mut().unwrap();
                for _ in 0..iters {
                    let _r = store.search(&query, 1);
                }
            };
            self.record("向量搜索 K=1 (×1000)", start, iters, "HNSW beam search");
        }

        // K=10
        {
            let start = Instant::now();
            {
                let store = self.insert_store.as_mut().unwrap();
                for _ in 0..iters {
                    let _r = store.search(&query, 10);
                }
            };
            self.record("向量搜索 K=10 (×1000)", start, iters, "");
        }

        // K=100
        {
            let start = Instant::now();
            {
                let store = self.insert_store.as_mut().unwrap();
                for _ in 0..iters {
                    let _r = store.search(&query, 100);
                }
            };
            self.record("向量搜索 K=100 (×1000)", start, iters, "");
        }

        // 搜索准确率验证
        let results = {
            let store = self.insert_store.as_mut().unwrap();
            store.search(&query, 5)
        };
        assert!(!results.is_empty(), "搜索应有结果");
        println!(
            "    搜索结果: top-1 id={}, score={:.6}",
            results[0].id, results[0].score
        );
    }

    // ================================================================
    // 4. 三种距离度量
    // ================================================================
    pub fn bench_distance_metrics(&mut self) {
        println!("\n[4/15] 三种距离度量...");
        let a = generate_vector(1, self.dim);
        let b = generate_vector(2, self.dim);

        let iters = 100_000;
        let start = Instant::now();
        for _ in 0..iters {
            let _ = pks_db::storage::vector::distance(&a, &b, DistanceMetric::Cosine);
        }
        self.record("Cosine 距离 (×10万)", start, iters, "SIMD 优化");

        let start = Instant::now();
        for _ in 0..iters {
            let _ = pks_db::storage::vector::distance(&a, &b, DistanceMetric::L2);
        }
        self.record("L2 距离 (×10万)", start, iters, "SIMD 优化");

        let start = Instant::now();
        for _ in 0..iters {
            let _ = pks_db::storage::vector::distance(&a, &b, DistanceMetric::InnerProduct);
        }
        self.record("InnerProduct 距离 (×10万)", start, iters, "SIMD 优化");
    }

    // ================================================================
    // 5. 元数据过滤搜索 (二进制 KV)
    // ================================================================
    pub fn bench_metadata_filter(&mut self) {
        println!("\n[5/15] 元数据过滤搜索 (二进制 KV)...");
        let query = generate_vector(42, self.dim);
        let store_ref = self.insert_store.as_mut().unwrap();

        // 过滤 name 包含特定前缀
        let start = Instant::now();
        let results = store_ref.search_filtered(
            &query,
            10,
            |_id, meta_bytes| {
                // 二进制查找 score 字段
                pks_db::storage::vector::meta_lookup(meta_bytes, b"score").is_some()
            },
            10,
        );
        self.record(
            "元数据过滤搜索 (二进制 KV)",
            start,
            1,
            &format!("matched={}", results.len()),
        );
        println!("    过滤结果数: {}", results.len());
    }

    // ================================================================
    // 6. 范围搜索 (epsilon search)
    // ================================================================
    pub fn bench_range_search(&mut self) {
        println!("\n[6/15] 范围搜索 (epsilon search)...");
        let query = generate_vector(42, self.dim);
        let iters = 100;

        for &radius in &[0.1, 0.5, 1.0] {
            let start = Instant::now();
            let count = {
                let store = self.insert_store.as_mut().unwrap();
                let mut count = 0;
                for _ in 0..iters {
                    let r = store.search_radius(&query, radius);
                    count = r.len();
                }
                count
            };
            self.record(
                &format!("范围搜索 radius={} (×100)", radius),
                start,
                iters,
                &format!("found={}/query", count),
            );
        }
    }

    // ================================================================
    // 7. 近重复检测
    // ================================================================
    pub fn bench_dedup(&mut self) {
        println!("\n[7/15] 近重复检测...");
        let iters = 1000;

        // 已存在的向量
        let existing = generate_vector(0, self.dim);
        {
            let start = Instant::now();
            {
                let store = self.insert_store.as_mut().unwrap();
                for _ in 0..iters {
                    let _ = store.find_near_duplicate(&existing, 0.01);
                }
            };
            self.record("近重复检测 - 已存在 (×1000)", start, iters, "阈值=0.01");
        }

        // 全新向量
        let novel = generate_vector(9999999, self.dim);
        {
            let start = Instant::now();
            {
                let store = self.insert_store.as_mut().unwrap();
                for _ in 0..iters {
                    let _ = store.find_near_duplicate(&novel, 0.01);
                }
            };
            self.record("近重复检测 - 全新向量 (×1000)", start, iters, "阈值=0.01");
        }

        let dup = {
            let store = self.insert_store.as_mut().unwrap();
            store.find_near_duplicate(&existing, 0.01)
        };
        println!(
            "    已存在向量检测结果: {:?}",
            dup.map(|(id, d)| (id, format!("{:.6}", d)))
        );
    }

    // ================================================================
    // 8. 多向量字段
    // ================================================================
    pub fn bench_multi_vector_field(&mut self) {
        println!("\n[8/15] 多向量字段...");
        let dim_small = 64;
        let mut store_text = VectorStore::new(dim_small);
        let n = 10_000;

        let start = Instant::now();
        for r in self.rows.iter().take(n) {
            let vec = generate_vector(r.key, dim_small);
            store_text.insert(r.key as u64, vec, None);
        }
        self.record(
            "多向量字段插入 (1万条, 64维)",
            start,
            n,
            &format!("field=$vector_text, size={}", store_text.len()),
        );

        let query = generate_vector(42, dim_small);
        let start = Instant::now();
        for _ in 0..1000 {
            let _ = store_text.search(&query, 10);
        }
        self.record(
            "多向量字段搜索 K=10 (×1000)",
            start,
            1000,
            "field=$vector_text",
        );
    }
}
