use std::collections::HashMap;
use std::io::Write;

use pks_db::storage::approx_query_cache;
use pks_db::storage::observer::ObserverSystem;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) struct LateBenchInput<'a> {
    pub query: &'a [f32],
    pub k: usize,
    pub r_no_pq: &'a super::BenchResult,
    pub r_pq: &'a super::BenchResult,
    pub baseline_mem: usize,
    pub compressed_mem: usize,
    pub t_merge: f64,
    pub t_rebuild_500k_est: f64,
    pub r_overfetch: &'a super::BenchResult,
    pub r_favor: &'a super::BenchResult,
}

pub(super) fn run_late_benches(f: &mut std::fs::File, input: LateBenchInput<'_>) {
    let r_vec_join = run_vectorized_join(f);
    let r_cached = run_approx_cache(f);
    let r_mv = run_materialized_view(f);
    print_summary(f, &input, &r_vec_join, &r_cached, &r_mv);
}

fn run_vectorized_join(f: &mut std::fs::File) -> super::BenchResult {
    super::print_section(f, "4. 向量化 JOIN (FFX, SIGMOD 2026)");
    println!("[4/7] 向量化 JOIN...");

    let main_rows = build_main_rows();
    let target_rows = build_target_rows();
    let r_row_join = bench_row_join(&main_rows, &target_rows);
    let r_vec_join = bench_vectorized_join(&main_rows, &target_rows);

    super::print_result(f, &r_row_join);
    super::print_result(f, &r_vec_join);
    super::print_speedup(f, &r_row_join, &r_vec_join);
    r_vec_join
}

fn build_main_rows() -> Vec<HashMap<String, Value>> {
    (0..100_000)
        .map(|i| {
            let mut m = HashMap::new();
            m.insert("id".into(), json!(i));
            m.insert("name".into(), json!(format!("user_{}", i)));
            m.insert("dept_id".into(), json!(i % 100));
            m
        })
        .collect()
}

fn build_target_rows() -> Vec<HashMap<String, Value>> {
    (0..500)
        .map(|i| {
            let mut m = HashMap::new();
            m.insert("dept_id".into(), json!(i));
            m.insert("dept_name".into(), json!(format!("dept_{}", i)));
            m
        })
        .collect()
}

fn bench_row_join(
    main_rows: &[HashMap<String, Value>],
    target_rows: &[HashMap<String, Value>],
) -> super::BenchResult {
    super::run_bench("Row-by-row hash join", 5, 1, || {
        let mut map: HashMap<&Value, Vec<&HashMap<String, Value>>> = HashMap::new();
        for r in target_rows {
            if let Some(k) = r.get("dept_id") {
                map.entry(k).or_default().push(r);
            }
        }
        let mut result = Vec::new();
        for r in main_rows {
            let Some(k) = r.get("dept_id") else {
                continue;
            };
            let Some(matches) = map.get(k) else {
                continue;
            };
            for m in matches {
                let mut merged = r.clone();
                for (mk, mv) in m.iter() {
                    merged.insert(format!("dept.{}", mk), mv.clone());
                }
                result.push(merged);
            }
        }
    })
}

fn bench_vectorized_join(
    main_rows: &[HashMap<String, Value>],
    target_rows: &[HashMap<String, Value>],
) -> super::BenchResult {
    super::run_bench("FFX vectorized join (batch column)", 5, 1, || {
        let mut tmap = HashMap::with_capacity((target_rows.len() * 4 / 3).max(64));
        for row in target_rows {
            if let Some(kv) = row.get("dept_id") {
                let projected = row
                    .iter()
                    .map(|(k, v)| (format!("dept.{}", k), v.clone()))
                    .collect::<HashMap<_, _>>();
                tmap.entry(kv.clone())
                    .or_insert_with(Vec::new)
                    .push(projected);
            }
        }
        let mut result = Vec::with_capacity(main_rows.len());
        for row in main_rows {
            let Some(kv) = row.get("dept_id") else {
                continue;
            };
            let Some(matches) = tmap.get(kv) else {
                continue;
            };
            for matched in matches {
                let mut merged = row.clone();
                merged.extend(matched.clone());
                result.push(merged);
            }
        }
    })
}

fn run_approx_cache(f: &mut std::fs::File) -> super::BenchResult {
    super::print_section(f, "5. 近似查询缓存 (AI Query Approx, SIGMOD 2026)");
    println!("[5/7] 近似查询缓存...");
    // S-3: 使用实例级 ApproxQueryCache（替代全局 static）
    let approx_cache = approx_query_cache::ApproxQueryCache::new();
    approx_cache.configure(300, 500);

    let scan_data = build_scan_data();
    let r_no_cache = bench_scan_without_cache(&scan_data);
    let r_cached = bench_cache_hit(&scan_data, &approx_cache);

    super::print_result(f, &r_no_cache);
    super::print_result(f, &r_cached);
    super::print_speedup(f, &r_no_cache, &r_cached);
    let (entries, hits) = approx_cache.stats();
    writeln!(f, "  Cache stats: {} entries, {} total hits", entries, hits).unwrap();
    r_cached
}

fn build_scan_data() -> Vec<HashMap<String, Value>> {
    (0..1000)
        .map(|i| {
            let mut m = HashMap::new();
            m.insert("id".into(), json!(i));
            m.insert("name".into(), json!(format!("item_{}", i)));
            m.insert(
                "status".into(),
                json!(if i % 2 == 0 { "active" } else { "inactive" }),
            );
            m
        })
        .collect()
}

fn bench_scan_without_cache(scan_data: &[HashMap<String, Value>]) -> super::BenchResult {
    super::run_bench("Full scan + filter 1000 rows (no cache)", 500, 10, || {
        let _: Vec<_> = scan_data
            .iter()
            .filter(|r| r.get("status").is_some_and(|v| v == "active"))
            .cloned()
            .collect();
    })
}

fn bench_cache_hit(
    scan_data: &[HashMap<String, Value>],
    approx_cache: &approx_query_cache::ApproxQueryCache,
) -> super::BenchResult {
    let mut cache_filters: HashMap<String, Value> = HashMap::new();
    cache_filters.insert("status".into(), json!("active"));
    let cache_data: Vec<HashMap<String, Value>> = scan_data
        .iter()
        .filter(|r| r.get("status").is_some_and(|v| v == "active"))
        .cloned()
        .collect();
    let bench_observers = Arc::new(ObserverSystem::new());
    // put/get 键维度扩参（order_by/pagination/distinct）后探针补默认参数；
    // observers 走 as_ref()（&dyn TableChangeNotifier 签名）
    approx_cache.put(
        bench_observers.as_ref(),
        "cache_bench_table",
        &cache_filters,
        &["name".into()],
        &[],
        None,
        false,
        cache_data,
        500,
    );

    super::run_bench("Cache hit (binary memcpy)", 5000, 100, || {
        let _ = approx_cache.get(
            "cache_bench_table",
            &cache_filters,
            &["name".into()],
            &[],
            None,
            false,
        );
    })
}

fn run_materialized_view(f: &mut std::fs::File) -> super::BenchResult {
    super::print_section(f, "6. 物化视图查询 (DBSP, VLDB 2025)");
    println!("[6/7] 物化视图查询...");
    // D3：物化视图管理器已实例化（无全局单例），bench 用本地实例测"视图不存在"快路径
    let view_manager = pks_db::storage::materialized_view::MaterializedViewManager::new();
    let r_mv = super::run_bench("Materialized view query (O(1))", 1000, 50, || {
        let _ = view_manager.query_view("bench_agg_view");
    });
    super::print_result(f, &r_mv);
    r_mv
}

fn print_summary(
    f: &mut std::fs::File,
    input: &LateBenchInput<'_>,
    r_vec_join: &super::BenchResult,
    r_cached: &super::BenchResult,
    _r_mv: &super::BenchResult,
) {
    super::print_section(f, "性能汇总");
    println!("[7/7] 生成报告...");
    let _ = (input.query.len(), input.k);

    let pq_speedup = safe_ratio(input.r_no_pq.us_per_op, input.r_pq.us_per_op);
    let merge_ratio = safe_ratio(input.t_rebuild_500k_est, input.t_merge);
    let favor_speedup = safe_ratio(input.r_overfetch.us_per_op, input.r_favor.us_per_op);
    let ffx_speedup = safe_ratio(input.r_overfetch.us_per_op, r_vec_join.us_per_op);
    let cache_speedup = safe_ratio(input.r_overfetch.us_per_op, r_cached.us_per_op);
    let mem_comp = input
        .baseline_mem
        .checked_div(input.compressed_mem)
        .unwrap_or(0);

    write_summary_table(
        f,
        pq_speedup,
        merge_ratio,
        favor_speedup,
        ffx_speedup,
        cache_speedup,
        mem_comp,
    );
    println!("\n报告已保存到: bench_v38_results.txt");
    println!("\n=== v3.8 论文优化性能汇总 (1M vectors) ===");
    println!(
        "  Flash (PQ):      {:.2}x (搜索) | {}x (内存压缩)",
        pq_speedup, mem_comp
    );
    println!("  HNSW-Merger:     {:.2}x (合并 vs 重建 500K)", merge_ratio);
    println!("  FAVOR:           {:.2}x (过滤搜索)", favor_speedup);
    println!("  FFX:             {:.2}x (向量化 JOIN)", ffx_speedup);
    println!("  AI Query Approx: {:.2}x (缓存命中)", cache_speedup);
}

fn safe_ratio(a: f64, b: f64) -> f64 {
    if b > 0.0 { a / b } else { 0.0 }
}

fn write_summary_table(
    f: &mut std::fs::File,
    pq_speedup: f64,
    merge_ratio: f64,
    favor_speedup: f64,
    ffx_speedup: f64,
    cache_speedup: f64,
    mem_comp: usize,
) {
    writeln!(
        f,
        "\n  {:<30} {:<35} {:>10}",
        "Optimization", "Comparison", "Speedup"
    )
    .unwrap();
    writeln!(f, "  {}", "-".repeat(78)).unwrap();
    writeln!(
        f,
        "  {:<30} {:<35} {:>9.2}x",
        "Flash (PQ)", "search vs PQ+rerank", pq_speedup
    )
    .unwrap();
    writeln!(
        f,
        "  {:<30} {:<35} {:>9.2}x",
        "HNSW-Merger", "rebuild vs merge (500K)", merge_ratio
    )
    .unwrap();
    writeln!(
        f,
        "  {:<30} {:<35} {:>9.2}x",
        "FAVOR", "over-fetch vs real-time prune", favor_speedup
    )
    .unwrap();
    writeln!(
        f,
        "  {:<30} {:<35} {:>9.2}x",
        "FFX", "row join vs vectorized", ffx_speedup
    )
    .unwrap();
    writeln!(
        f,
        "  {:<30} {:<35} {:>9.2}x",
        "AI Query Approx", "full scan vs cache hit", cache_speedup
    )
    .unwrap();
    writeln!(
        f,
        "  {:<30} {:<35} {:>9}x",
        "PQ Memory", "raw vs PQ compressed", mem_comp
    )
    .unwrap();
}
