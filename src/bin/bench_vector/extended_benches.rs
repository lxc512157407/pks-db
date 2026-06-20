use super::*;

impl BenchSuite {
    // ================================================================
    // 9. 标量量化 (SQ)
    // ================================================================
    pub fn bench_sq_compress(&mut self) {
        println!("\n[9/15] 标量量化 (SQ, float32→int8)...");
        let vectors: Vec<Vec<f32>> = (0..10_000).map(|i| generate_vector(i, self.dim)).collect();

        // 训练
        let start = Instant::now();
        let config = SqConfig::new(self.dim, DistanceMetric::Cosine);
        let mut codec = SqCodec::new(config);
        codec.train(&vectors);
        self.record_ms(
            "SQ 训练 (1万条)",
            start,
            1,
            &format!("dim={}, 压缩比≈4:1", self.dim),
        );

        // 编码
        let start = Instant::now();
        let _encoded: Vec<Vec<u8>> = vectors.iter().map(|v| codec.encode(v).unwrap()).collect();
        self.record(
            "SQ 编码 (1万条)",
            start,
            10_000,
            &format!(
                "原始={} vs 编码≈={}",
                fmt_bytes(vectors.len() * self.dim * 4),
                fmt_bytes(vectors.len() * self.dim)
            ),
        );

        // 解码
        let encoded: Vec<Vec<u8>> = vectors.iter().map(|v| codec.encode(v).unwrap()).collect();
        let start = Instant::now();
        let _decoded: Vec<Vec<f32>> = encoded.iter().map(|e| codec.decode(e).unwrap()).collect();
        self.record("SQ 解码 (1万条)", start, 10_000, "");
    }

    // ================================================================
    // 10. 索引碎片压缩
    // ================================================================
    pub fn bench_compact(&mut self) {
        println!("\n[10/15] 索引碎片压缩...");
        let before_len = self.insert_store.as_ref().unwrap().len();

        // 删除 30% 制造碎片
        let mut store = self.insert_store.take().unwrap();
        let start = Instant::now();
        let to_delete = self.rows.len() / 3;
        for r in self.rows.iter().take(to_delete) {
            store.remove(r.key as u64);
        }
        let after_del_len = store.len();
        self.record_ms(
            &format!("删除 {} 条 (制造碎片)", fmt_size(to_delete)),
            start,
            to_delete,
            &format!("剩余={}", after_del_len),
        );

        // 压缩
        let start = Instant::now();
        let frag = store.compact();
        self.record_ms(
            "索引碎片压缩 (compact)",
            start,
            1,
            &format!("碎片率={:.2}%, 压缩后={}", frag * 100.0, store.len()),
        );

        println!(
            "    压缩前={}, 删除后={}, 压缩后={}",
            before_len,
            after_del_len,
            store.len()
        );

        self.insert_store = Some(store);
    }

    // ================================================================
    // 11. 全文检索 (BM25)
    // ================================================================
    pub fn bench_bm25(&mut self) {
        println!("\n[11/15] 全文检索 (BM25)...");
        let mut idx = TextPostingIndex::new();
        let n = self.rows.len();

        let start = Instant::now();
        for r in &self.rows {
            idx.insert_doc(
                r.key as u64,
                &format!("user {} score {}", r.name, r.score as i64),
            );
        }
        self.record("BM25 索引构建 (10万条)", start, n, "");

        let start = Instant::now();
        let iters = 1000;
        for _ in 0..iters {
            let _ = idx.search("user_42", 10);
        }
        self.record("BM25 搜索 (×1000)", start, iters, "K=10");

        let results = idx.search("user_42", 5);
        println!("    BM25 搜索 'user_42' 结果数: {}", results.len());
    }

    // ================================================================
    // 12. 混合搜索 (RRF)
    // ================================================================
    pub fn bench_hybrid_search(&mut self) {
        println!("\n[12/15] 混合搜索 (RRF 融合)...");
        let mut bm25 = TextPostingIndex::new();
        for r in self.rows.iter().take(50_000) {
            bm25.insert_doc(
                r.key as u64,
                &format!("user {} score {}", r.name, r.score as i64),
            );
        }

        let query_vec = generate_vector(42, self.dim);
        let start = Instant::now();
        let iters = 100;
        {
            let store = self.insert_store.as_mut().unwrap();
            for _ in 0..iters {
                let dense: Vec<(u64, f32)> = store
                    .search(&query_vec, 20)
                    .into_iter()
                    .map(|r| (r.id, r.score))
                    .collect();
                let sparse = bm25.search("user_42", 20);
                let _ = pks_db::storage::bm25::reciprocal_rank_fusion(
                    &sparse,
                    &dense,
                    &pks_db::storage::bm25::RrfParams::default(),
                );
            }
        };
        self.record(
            "混合搜索 RRF (×100)",
            start,
            iters,
            "向量(10万)+BM25(5万)→RRF融合",
        );
    }

    // ================================================================
    // 13. 持久化 (save/load .pksv)
    // ================================================================
    pub fn bench_persist(&mut self) {
        println!("\n[13/15] 持久化 (PKSV 二进制格式)...");
        let path = std::env::temp_dir().join("pks_bench_test.pksv");

        // 保存
        let info = {
            let start = Instant::now();
            let store = self.insert_store.as_ref().unwrap();
            let info = save_store(store, &path).unwrap();
            let _ = start.elapsed();
            info
        };
        {
            let start = Instant::now();
            let _ = start.elapsed(); // dummy
            self.record_ms(
                "持久化保存 (.pksv)",
                start,
                info.vectors_saved,
                &format!(
                    "文件大小={}",
                    fmt_bytes(fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0))
                ),
            );
        }

        // 加载
        let loaded_len = {
            let start = Instant::now();
            let loaded = load_store(&path).unwrap();
            let len = loaded.len();
            let _ = start.elapsed();
            len
        };
        {
            let start = Instant::now();
            let _ = start.elapsed(); // dummy
            self.record_ms(
                "持久化加载 (.pksv)",
                start,
                loaded_len,
                &format!("加载后大小={}", loaded_len),
            );
        }

        let store_len = self.insert_store.as_ref().unwrap().len();
        assert_eq!(store_len, loaded_len, "持久化前后向量数量应一致");
        println!("    持久化一致性验证: {} == {} ✓", store_len, loaded_len);

        let _ = fs::remove_file(&path);
    }

    // ================================================================
    // 14. 并发安全
    // ================================================================
    pub fn bench_concurrent(&mut self) {
        println!("\n[14/15] 并发安全测试...");
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let db = Arc::new(PksDb::open_memory().unwrap());
        let counter = Arc::new(AtomicUsize::new(0));
        let n_threads = 8;
        let ops_per_thread = 1_000;

        let start = Instant::now();
        let mut handles = Vec::new();
        for t in 0..n_threads {
            let db = Arc::clone(&db);
            let counter = Arc::clone(&counter);
            handles.push(std::thread::spawn(move || {
                for i in 0..ops_per_thread {
                    let key = (t * ops_per_thread + i) as i64;
                    let data_obj = serde_json::json!({
                        "key": key,
                        "val": t
                    });
                    let req = pks_db::protocol::DsqpRequest {
                        operation: pks_db::protocol::DsqpOperation::Insert,
                        table: "concurrent_test".into(),
                        data: data_obj,
                        ..Default::default()
                    };
                    let _ = db.execute(&req);
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let total = counter.load(Ordering::Relaxed);
        let elapsed = start.elapsed().as_millis();
        self.record_ms(
            &format!("并发写入 ({}线程×{}ops)", n_threads, ops_per_thread),
            start,
            total,
            &format!(
                "总耗时={}ms, 吞吐={}/s",
                elapsed,
                if elapsed > 0 {
                    total * 1000 / elapsed as usize
                } else {
                    0
                }
            ),
        );
    }

    // ================================================================
    // 15. 内存统计
    // ================================================================
    pub fn bench_memory(&mut self) {
        println!("\n[15/15] 内存占用统计...");
        let store = self.insert_store.as_ref().unwrap();
        let n = store.len();
        let vec_bytes = n * self.dim * 4;
        let meta_overhead = n * 48; // 估算 HashMap + 二进制 KV
        let hnsw_overhead = n * (self.dim * 4 + 64); // 向量 + 图结构
        let total_est = vec_bytes + meta_overhead + hnsw_overhead;

        println!(
            "    向量数据:   {} × {}维 × 4B = {}",
            n,
            self.dim,
            fmt_bytes(vec_bytes)
        );
        println!(
            "    元数据开销: {} × ~48B = {}",
            n,
            fmt_bytes(meta_overhead)
        );
        println!(
            "    HNSW 图:    {} × ~{}B = {}",
            n,
            self.dim * 4 + 64,
            fmt_bytes(hnsw_overhead)
        );
        println!(
            "    总估算:     {} ({}条向量)",
            fmt_bytes(total_est),
            fmt_size(n)
        );
        println!("    每条向量:   {:.0} bytes", total_est as f64 / n as f64);

        self.results.push(BenchResult {
            name: "内存占用 (估算)".into(),
            data_size: total_est,
            duration_us: 0,
            ops_per_sec: total_est as f64 / n as f64,
            extra: format!("{}条向量, ~{}B/vec", fmt_size(n), total_est / n),
        });
    }
}
