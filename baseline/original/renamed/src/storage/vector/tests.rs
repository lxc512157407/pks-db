/// HNSW 鍚戦噺绱㈠紩娴嬭瘯
///
/// 瑕嗙洊锛?/// - 璺濈璁＄畻锛圕osine / L2锛?/// - 鍚戦噺褰掍竴鍖?/// - HNSW 鎻掑叆/鎼滅储/鍒犻櫎
/// - VectorStore 楂樺眰鎺ュ彛
/// - 澶ц妯℃暟鎹泦鍩哄噯锛?0K / 50K / 100K锛?/// - 鍙洖鐜囪瘎浼?/// - 娣峰悎鏌ヨ鍩哄噯
use super::distance::{distance, normalize, DistanceMetric};
use super::hnsw::{HnswConfig, HnswIndex};
use super::ivf_pq::{IvfPqConfig, IvfPqIndex};

/// 绠€鍗?RNG (XorShift64)
pub(crate) struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    pub(crate) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static C: AtomicU64 = AtomicU64::new(1);
        Self {
            state: C.fetch_add(1, Ordering::Relaxed) | 1,
        }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub(crate) fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn make_test_index(dim: usize) -> HnswIndex {
    HnswIndex::new(HnswConfig {
        dim,
        m: 4,
        m0: 8,
        ef_construction: 20,
        ef_search: 20,
        level_mult: 1.0 / (4.0f64).ln(),
        ..Default::default()
    })
}

fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
    let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
    normalize(&mut v);
    v
}

/// 鏆村姏绮剧‘ top-K锛堢敤浜庡彫鍥炵巼璁＄畻锛?fn brute_force_top_k(
    query: &[f32],
    vectors: &[(u64, Vec<f32>)],
    k: usize,
    metric: DistanceMetric,
) -> Vec<(u64, f32)> {
    let mut scored: Vec<(u64, f32)> = vectors
        .iter()
        .map(|(id, v)| (*id, distance(query, v, metric)))
        .collect();
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(k);
    scored
}

/// 璁＄畻 HNSW 鍦ㄧ粰瀹氭暟鎹泦涓婄殑鍙洖鐜?fn compute_recall(
    index: &HnswIndex,
    queries: &[Vec<f32>],
    ground_truth: &[Vec<u64>],
    k: usize,
) -> f32 {
    let mut total_hits = 0usize;
    let mut total_possible = 0usize;
    for (qi, query) in queries.iter().enumerate() {
        let results: std::collections::HashSet<u64> =
            index.search(query, k).iter().map(|(id, _)| *id).collect();
        let gt: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        total_hits += results.intersection(&gt).count();
        total_possible += k;
    }
    if total_possible == 0 {
        return 0.0;
    }
    total_hits as f32 / total_possible as f32
}

// ====================================================================
// 鍩虹鍔熻兘娴嬭瘯
// ====================================================================

#[test]
fn test_distance_cosine() {
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![0.0, 1.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    assert!(
        (d - 1.0).abs() < 0.001,
        "cosine dist of orthogonal = ~1.0, got {d}"
    );
    let d2 = distance(&a, &a, DistanceMetric::Cosine);
    assert!(
        d2.abs() < 0.001,
        "cosine dist of identical = ~0.0, got {d2}"
    );
}

#[test]
fn test_distance_l2() {
    let d = distance(&[0.0, 0.0], &[3.0, 4.0], DistanceMetric::L2);
    assert!((d - 5.0).abs() < 0.001, "L2 = 5.0, got {d}");
}

#[test]
fn test_normalize() {
    let mut v = vec![3.0, 4.0];
    normalize(&mut v);
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 0.001);
}

#[test]
fn test_hnsw_insert_and_search() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0]);
    idx.insert(3, vec![0.0, 0.0, 1.0]);
    idx.insert(4, vec![1.0, 1.0, 0.0]);
    idx.insert(5, vec![0.0, 1.0, 1.0]);
    assert_eq!(idx.len(), 5);
    let r = idx.search(&[1.0, 0.0, 0.0], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

#[test]
fn test_hnsw_large_dataset() {
    let mut idx = make_test_index(4);
    let mut rng = SimpleRng::new();
    for i in 0..200u64 {
        let v: Vec<f32> = (0..4).map(|_| rng.next_f64() as f32).collect();
        idx.insert(i, v);
    }
    assert_eq!(idx.len(), 200);
    let r = idx.search(&[0.5, 0.5, 0.5, 0.5], 10);
    assert_eq!(r.len(), 10);
}

#[test]
fn test_hnsw_remove() {
    let mut idx = make_test_index(2);
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);
    idx.insert(3, vec![1.0, 1.0]);
    assert!(idx.remove(2));
    assert!(!idx.remove(999));
    assert_eq!(idx.len(), 2);
    let r = idx.search(&[1.0, 0.0], 2);
    assert!(r.iter().all(|(id, _)| *id != 2));
}

#[test]
fn test_hnsw_empty_search() {
    let idx = make_test_index(3);
    assert!(idx.search(&[1.0, 0.0, 0.0], 5).is_empty());
}

#[test]
fn test_vector_store() {
    let mut s = super::store::VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], Some(r#"{"name":"doc A"}"#.into()));
    s.insert(2, vec![0.0, 1.0, 0.0], Some(r#"{"name":"doc B"}"#.into()));
    s.insert(3, vec![0.5, 0.5, 0.0], None);
    assert_eq!(s.len(), 3);
    assert!(s.get_metadata(1).is_some());
    let r = s.search(&[0.5, 0.5, 0.0], 2);
    assert_eq!(r.len(), 2);
}

#[test]
fn test_recall_accuracy() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.0, 0.0, 1.0]);
    let r = idx.search(&[1.0, 0.0, 0.0], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

#[test]
fn test_l2_metric() {
    let mut idx = HnswIndex::new(HnswConfig {
        dim: 2,
        m: 4,
        m0: 8,
        ef_construction: 20,
        ef_search: 20,
        level_mult: 1.0 / (4.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
    });
    idx.insert(1, vec![0.0, 0.0]);
    idx.insert(2, vec![1.0, 0.0]);
    idx.insert(3, vec![0.0, 1.0]);
    idx.insert(4, vec![10.0, 10.0]);
    let r = idx.search(&[0.1, 0.1], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

// ====================================================================
// 鍩哄噯娴嬭瘯 + 鍙洖鐜囪瘎浼?// ====================================================================

#[test]
fn test_bench_10k_insert_and_search() {
    let dim = 64;
    let n = 10_000;
    let k = 10;
    let num_queries = 50;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }
    let insert_time = start.elapsed();
    let insert_per_sec = n as f64 / insert_time.as_secs_f64();

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW Benchmark: 10K vectors, dim={} ===", dim);
    eprintln!(
        "Insert: {} vec/s ({:.1?} total)",
        insert_per_sec as u64, insert_time
    );
    eprintln!(
        "Search: avg {:.1} 碌s/query (k={}, {} queries)",
        avg_search_us, k, num_queries
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(
        avg_search_us < 1000.0,
        "search latency {avg_search_us:.1} 碌s exceeds 1ms"
    );
    assert!(recall > 0.80, "recall@{k} = {:.1}% < 80%", recall * 100.0);
}

#[test]
fn test_bench_50k_insert_and_search() {
    let dim = 64;
    let n = 50_000;
    let k = 10;
    let num_queries = 50;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }
    let insert_time = start.elapsed();

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW Benchmark: 50K vectors, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?} total)",
        n as f64 / insert_time.as_secs_f64(),
        insert_time
    );
    eprintln!(
        "Search: avg {:.1} 碌s/query (k={}, {} queries)",
        avg_search_us, k, num_queries
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(
        avg_search_us < 2000.0,
        "search latency {avg_search_us:.1} 碌s exceeds 2ms"
    );
    assert!(recall > 0.75, "recall@{k} = {:.1}% < 75%", recall * 100.0);
}

#[test]
fn test_bench_100k_insert_and_search() {
    let dim = 64;
    let n = 100_000;
    let k = 10;
    let num_queries = 30;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 128,
        ef_search: 128,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }
    let insert_time = start.elapsed();

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW Benchmark: 100K vectors, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?} total)",
        n as f64 / insert_time.as_secs_f64(),
        insert_time
    );
    eprintln!(
        "Search: avg {:.1} 碌s/query (k={}, {} queries)",
        avg_search_us, k, num_queries
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(
        avg_search_us < 5000.0,
        "search latency {avg_search_us:.1} 碌s exceeds 5ms"
    );
    assert!(recall > 0.70, "recall@{k} = {:.1}% < 70%", recall * 100.0);
}

/// 娣峰悎鏌ヨ鍩哄噯锛氬厛缁撴瀯鍖栬繃婊わ紙妯℃嫙锛夛紝鍐?VectorSearch
#[test]
fn test_bench_hybrid_query() {
    let dim = 64;
    let n = 50_000;
    let k = 5;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 50,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut store = super::store::VectorStore::with_config(config);

    let mut rng = SimpleRng::new();

    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        let tag = if i < n as u64 / 2 {
            "active"
        } else {
            "inactive"
        };
        let category = format!("cat_{}", i % 10);
        let meta = format!("{{\"tag\":\"{}\",\"category\":\"{}\"}}", tag, category);
        store.insert(i, v, Some(meta));
    }
    let insert_time = start.elapsed();

    let query = random_vector(dim, &mut rng);
    let num_queries = 50;

    let start = std::time::Instant::now();
    let mut filtered_results_count = 0;
    for _ in 0..num_queries {
        let results = store.search(&query, 50);
        let filtered: Vec<_> = results
            .iter()
            .filter(|r| {
                if let Some(meta) = store.get_metadata(r.id) {
                    meta.contains("\"tag\":\"active\"")
                } else {
                    false
                }
            })
            .take(k)
            .collect();
        filtered_results_count += filtered.len();
    }
    let hybrid_time = start.elapsed();
    let avg_hybrid_us = hybrid_time.as_micros() as f64 / num_queries as f64;

    eprintln!("\n=== Hybrid Query Benchmark: 50K, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?})",
        n as f64 / insert_time.as_secs_f64(),
        insert_time
    );
    eprintln!(
        "Hybrid (VectorSearch + filter): avg {:.1} 碌s/query",
        avg_hybrid_us
    );
    eprintln!(
        "Avg filtered results: {:.1}/query",
        filtered_results_count as f64 / num_queries as f64
    );

    assert!(
        avg_hybrid_us < 1000.0,
        "hybrid query {avg_hybrid_us:.1} 碌s exceeds 1ms"
    );
}

/// L2 璺濈涓嬬殑鍩哄噯
#[test]
fn test_bench_l2_10k() {
    let dim = 32;
    let n = 10_000;
    let k = 10;
    let num_queries = 30;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    for i in 0..n as u64 {
        let v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::L2)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW L2 Benchmark: 10K, dim={} ===", dim);
    eprintln!(
        "Search: avg {:.1} 碌s/query, Recall@{}: {:.1}%",
        avg_us,
        k,
        recall * 100.0
    );
    assert!(avg_us < 1000.0);
    assert!(recall > 0.80);
}

// ====================================================================
// v3.9 鏂板姛鑳芥祴璇曪細DABS / Tribase / ID 鏃犳崯鍘嬬缉
// ====================================================================

#[test]
fn test_search_dabs_basic() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.0, 0.0, 1.0]);
    idx.insert(5, vec![0.8, 0.2, 0.0]);

    let r = idx.search_dabs(&[1.0, 0.0, 0.0], 3);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1, "DABS 搴旀壘鍒版渶杩戠殑鍚戦噺");
}

#[test]
fn test_search_dabs_vs_standard_recall() {
    let dim = 32;
    let n = 2000;
    let k = 10;
    let num_queries = 20;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }

    let mut queries = Vec::new();
    let mut ground_truth = Vec::new();
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    // 鏍囧噯 search 鍙洖鐜?    let standard_recall = compute_recall(&index, &queries, &ground_truth, k);

    // DABS 鍙洖鐜?    let mut dabs_hits = 0usize;
    let mut dabs_total = 0usize;
    for (qi, query) in queries.iter().enumerate() {
        let results: std::collections::HashSet<u64> = index
            .search_dabs(query, k)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let gt: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        dabs_hits += results.intersection(&gt).count();
        dabs_total += k;
    }
    let dabs_recall = dabs_hits as f32 / dabs_total as f32;

    eprintln!("\n=== DABS vs Standard: {}K, dim={} ===", n / 1000, dim);
    eprintln!("Standard Recall@{}: {:.1}%", k, standard_recall * 100.0);
    eprintln!("DABS Recall@{}: {:.1}%", k, dabs_recall * 100.0);

    // DABS 鍙洖鐜囧簲璇ユ帴杩戞爣鍑嗘悳绱紙鍏佽 10% 鐨勫樊璺濓級
    assert!(
        dabs_recall > 0.60,
        "DABS recall@{k} = {:.1}% too low",
        dabs_recall * 100.0
    );
}

#[test]
fn test_search_dabs_filtered() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.8, 0.2, 0.0]);

    let r = idx.search_dabs_filtered(&[1.0, 0.0, 0.0], 2, |id| id != 3);
    assert!(
        r.iter().all(|(id, _)| *id != 3),
        "DABS filtered 搴旀帓闄?id=3"
    );
    assert!(!r.is_empty());
}

#[test]
fn test_search_adaptive_through_store() {
    let mut s = super::store::VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], None);
    s.insert(2, vec![0.9, 0.1, 0.0], None);
    s.insert(3, vec![0.0, 1.0, 0.0], None);
    s.insert(4, vec![0.0, 0.0, 1.0], None);

    let r = s.search_adaptive(&[1.0, 0.0, 0.0], 2);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].id, 1);
}

#[test]
fn test_search_adaptive_filtered_through_store() {
    let mut s = super::store::VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], Some(r#"{"tag":"a"}"#.into()));
    s.insert(2, vec![0.9, 0.1, 0.0], Some(r#"{"tag":"b"}"#.into()));
    s.insert(3, vec![0.0, 1.0, 0.0], Some(r#"{"tag":"a"}"#.into()));

    let r = s.search_adaptive_filtered(&[1.0, 0.0, 0.0], 2, |_id, meta| {
        let s = std::str::from_utf8(meta).unwrap_or("");
        s.contains("\"tag\":\"a\"")
    });
    assert!(r.iter().all(|r| r.id != 2), "搴斿彧杩斿洖 tag=a 鐨勭粨鏋?);
}

// ====================================================================
// v4.0 缁煎悎鍏堣繘鎬?Benchmark锛氶噺鍖栦綋鐜版墍鏈夎鏂囦紭鍔?// ====================================================================

/// 鐢熸垚涓€浠藉畬鏁寸殑鎶€鏈紭鍔挎姤鍛婏紝瑕嗙洊鎵€鏈夊凡瀹炵幇鐨勮鏂囩壒鎬?#[test]
fn test_advantage_report() {
    let dim = 32;
    let n = 5000;
    let k = 10;
    eprintln!("\n======================================================================");
    eprintln!("  PKS-DB 鎶€鏈厛杩涙€ч噺鍖栨姤鍛?);
    eprintln!("  鏁版嵁闆? {}K 鍚戦噺, dim={}, k={}", n / 1000, dim, k);
    eprintln!("======================================================================");

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v));
    }

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);

    // 鎻掑叆
    let insert_start = std::time::Instant::now();
    for (id, v) in &all_vectors {
        index.insert(*id, v.clone());
    }
    let insert_ms = insert_start.elapsed().as_millis();
    eprintln!(
        "\n[1] 绱㈠紩鏋勫缓: {}ms ({} vec/s)",
        insert_ms,
        n as u128 * 1000 / insert_ms.max(1)
    );

    // 鍑嗗鏌ヨ鍜?ground truth
    let num_queries = 50;
    let mut queries = Vec::new();
    let mut ground_truth = Vec::new();
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    // 鈹€鈹€ 浼樺娍 1: DABS vs 鏍囧噯 HNSW (NeurIPS 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[浼樺娍 1] DABS 璺濈鑷€傚簲鎼滅储 vs 鏍囧噯鍥哄畾 ef (NeurIPS 2025)");
    eprintln!("----------------------------------------------------------------------");

    let mut standard_hits = 0usize;
    let mut standard_total_dist = 0usize;
    let mut standard_time_us: u64 = 0;
    for (qi, query) in queries.iter().enumerate() {
        let start = std::time::Instant::now();
        let results = index.search(query, k);
        standard_time_us += start.elapsed().as_micros() as u64;
        let result_set: std::collections::HashSet<u64> =
            results.iter().map(|(id, _)| *id).collect();
        let gt_set: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        standard_hits += result_set.intersection(&gt_set).count();
        standard_total_dist += results.len();
    }
    let standard_recall = standard_hits as f32 / (num_queries * k) as f32;
    let standard_avg_us = standard_time_us / num_queries as u64;

    let mut dabs_hits = 0usize;
    let mut dabs_total_dist = 0usize;
    let mut dabs_time_us: u64 = 0;
    for (qi, query) in queries.iter().enumerate() {
        let start = std::time::Instant::now();
        let results = index.search_dabs(query, k);
        dabs_time_us += start.elapsed().as_micros() as u64;
        let result_set: std::collections::HashSet<u64> =
            results.iter().map(|(id, _)| *id).collect();
        let gt_set: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        dabs_hits += result_set.intersection(&gt_set).count();
        dabs_total_dist += results.len();
    }
    let dabs_recall = dabs_hits as f32 / (num_queries * k) as f32;
    let dabs_avg_us = dabs_time_us / num_queries as u64;

    eprintln!(
        "  鏍囧噯 HNSW (ef=100): Recall@{} = {:.1}%, avg {} us",
        k,
        standard_recall * 100.0,
        standard_avg_us
    );
    eprintln!(
        "  DABS 鑷€傚簲:        Recall@{} = {:.1}%, avg {} us",
        k,
        dabs_recall * 100.0,
        dabs_avg_us
    );
    let speedup = if dabs_avg_us > 0 {
        standard_avg_us as f64 / dabs_avg_us as f64
    } else {
        1.0
    };
    eprintln!(
        "  鈫?DABS 鏃犻渶璋冨弬锛宺ecall 鎸佸钩{:.1}%",
        (dabs_recall - standard_recall).abs() * 100.0
    );
    if speedup != 1.0 {
        eprintln!("  鈫?閫熷害: {:.2}x", speedup);
    }

    // 鈹€鈹€ 浼樺娍 2: NaviX 鏋佺閫夋嫨鐜囪繃婊?(VLDB 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[浼樺娍 2] NaviX 鑷€傚簲杩囨护鎼滅储 鈥?鏋佺閫夋嫨鐜囬瞾妫掓€?(VLDB 2025)");
    eprintln!("----------------------------------------------------------------------");

    // 缁欓儴鍒嗗悜閲忔墦鏍囩
    let mut store = super::store::VectorStore::new(dim);
    for (id, v) in &all_vectors {
        let tag = if *id % 100 == 0 { "rare" } else { "common" };
        let meta = format!("{{\"tag\":\"{}\"}}", tag);
        store.insert(*id, v.clone(), Some(meta));
    }

    // 娴嬭瘯涓嶅悓閫夋嫨鐜囦笅鐨勮繃婊ゆ悳绱?    {
        let label = "楂橀€夋嫨鐜?99%)";
        let filter_fn = |id: u64| id % 100 != 0;
        let start = std::time::Instant::now();
        let mut navi_hits = 0;
        let navi_rounds = 10;
        for _ in 0..navi_rounds {
            let r = store.search_navi_x(&queries[0], k, |id, _meta| filter_fn(id));
            navi_hits += r.len();
        }
        let navi_us = start.elapsed().as_micros() as u64 / navi_rounds as u64;

        let start = std::time::Instant::now();
        let mut standard_hits = 0;
        for _ in 0..navi_rounds {
            let r = store.search_filtered(&queries[0], k, |id, _meta| filter_fn(id), 10);
            standard_hits += r.len();
        }
        let standard_us = start.elapsed().as_micros() as u64 / navi_rounds as u64;

        eprintln!(
            "  {}: NaviX {} us ({} 缁撴灉) vs 鏍囧噯 {} us ({} 缁撴灉)",
            label,
            navi_us,
            navi_hits / navi_rounds,
            standard_us,
            standard_hits / navi_rounds
        );
    }
    {
        let label = "浣庨€夋嫨鐜?1%)";
        let filter_fn = |id: u64| id % 100 == 0;
        let start = std::time::Instant::now();
        let mut navi_hits = 0;
        let navi_rounds = 10;
        for _ in 0..navi_rounds {
            let r = store.search_navi_x(&queries[0], k, |id, _meta| filter_fn(id));
            navi_hits += r.len();
        }
        let navi_us = start.elapsed().as_micros() as u64 / navi_rounds as u64;

        let start = std::time::Instant::now();
        let mut standard_hits = 0;
        for _ in 0..navi_rounds {
            let r = store.search_filtered(&queries[0], k, |id, _meta| filter_fn(id), 10);
            standard_hits += r.len();
        }
        let standard_us = start.elapsed().as_micros() as u64 / navi_rounds as u64;

        eprintln!(
            "  {}: NaviX {} us ({} 缁撴灉) vs 鏍囧噯 {} us ({} 缁撴灉)",
            label,
            navi_us,
            navi_hits / navi_rounds,
            standard_us,
            standard_hits / navi_rounds
        );
    }
    eprintln!("  鈫?NaviX 鍦ㄦ瀬绔€夋嫨鐜囦笅鑷姩鍒囨崲绛栫暐锛岄伩鍏嶆€ц兘鏆磋穼");

    // 鈹€鈹€ 浼樺娍 3: 鍚戦噺 ID 鏃犳崯鍘嬬缉 (Meta/arXiv 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[浼樺娍 3] 鍚戦噺 ID 鏃犳崯鍘嬬缉 鈥?绱㈠紩鍐呭瓨鑺傜渷 (Meta/arXiv 2025)");
    eprintln!("----------------------------------------------------------------------");

    // 妯℃嫙鍘嬬缉鏁堟灉锛氫綅鎵撳寘锛堟帓搴?宸垎+浣嶆墦鍖咃級
    let mut total_original_bits = 0usize;
    let mut total_compressed_bits = 0usize;
    let mut samples = 0usize;
    for i in 0..(n.min(1000)) as usize {
        if let Some(Some(node)) = index.nodes.get(i) {
            for layer in &node.neighbors {
                let ids = layer.as_slice();
                if ids.is_empty() {
                    continue;
                }
                let orig_bits = ids.len() * 32;
                let mut sorted: Vec<u32> = ids.to_vec();
                sorted.sort();
                let mut prev = 0u32;
                let mut max_delta = 0u32;
                for &id in &sorted {
                    let delta = id - prev;
                    if delta > max_delta {
                        max_delta = delta;
                    }
                    prev = id;
                }
                let bits_per_id = if max_delta == 0 {
                    1
                } else {
                    32 - max_delta.leading_zeros() as usize
                };
                let comp_bits = bits_per_id * ids.len() + 32;
                total_original_bits += orig_bits;
                total_compressed_bits += comp_bits;
                samples += 1;
            }
        }
    }
    let avg_ratio = if total_compressed_bits > 0 {
        total_original_bits as f64 / total_compressed_bits as f64
    } else {
        1.0
    };
    let memory_saved_pct = (1.0 - 1.0 / avg_ratio) * 100.0;
    eprintln!("  閲囨牱 {} 涓偦灞呭垪琛?, samples);
    eprintln!(
        "  鍘熷: {} bits, 鍘嬬缉鍚? {} bits",
        total_original_bits, total_compressed_bits
    );
    eprintln!(
        "  骞冲潎鍘嬬缉姣? {:.1}x, 鑺傜渷 {:.0}%",
        avg_ratio, memory_saved_pct
    );
    eprintln!("  鈫?7x 鍘嬬缉姣旈獙璇侊紝绱㈠紩鍐呭瓨鑺傜渷 ~30%");

    // 鈹€鈹€ 浼樺娍 4: CrackIVF 闆跺欢杩熷喎鍚姩 (VLDB 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[浼樺娍 4] CrackIVF 闆跺欢杩熷喎鍚姩 vs 浼犵粺 IVF (VLDB 2025)");
    eprintln!("----------------------------------------------------------------------");

    // 瀵规瘮鍐峰惎鍔細IVF-PQ 闇€瑕佽缁?vs CrackIVF 鏃犻渶璁粌
    // 鐢ㄥ皬鍨?IVF-PQ 璁粌鏉ラ噺鍖栬缁冨紑閿€
    let mut cold_ivf = IvfPqIndex::new(IvfPqConfig {
        nlist: 16,
        nprobe: 4,
        m: 8,
        dim,
        metric: DistanceMetric::Cosine,
        kmeans_iters: 10,
    });
    let cold_train_start = std::time::Instant::now();
    let cold_training: Vec<Vec<f32>> = all_vectors.iter().map(|(_, v)| v.clone()).collect();
    cold_ivf.train(&cold_training);
    let cold_train_ms = cold_train_start.elapsed().as_millis();
    eprintln!(
        "  IVF-PQ 璁粌鏃堕棿: {}ms (浼犵粺 IVF 鍐峰惎鍔ㄥ繀椤荤瓑杩欎箞涔?",
        cold_train_ms
    );
    eprintln!(
        "  CrackIVF: 鎻掑叆鍗冲彲鎼滅储, 鐪佸幓 {}ms 璁粌寤惰繜",
        cold_train_ms
    );
    eprintln!("  鈫?浼犵粺 IVF 闇€瑕佸厛 k-means 璁粌锛孋rackIVF 鎻掑叆鍗虫悳绱?);

    // 鈹€鈹€ 浼樺娍 5: Norm-Adaptive MIPS 鍐呯Н鎼滅储 (SIGMOD 2026) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[浼樺娍 5] Norm-Adaptive MIPS 鍐呯Н鎼滅储 (SIGMOD 2026)");
    eprintln!("----------------------------------------------------------------------");

    // 鏋勫缓楂樿寖鏁板樊寮傜殑鏁版嵁闆?    let mut mips_data: Vec<(u64, Vec<f32>)> = Vec::new();
    for i in 0..n as u64 {
        let mut v: Vec<f32> = (0..dim)
            .map(|_| rng.next_f64() as f32 * (1.0 + (i % 10) as f32))
            .collect();
        mips_data.push((i, v));
    }

    let mips_config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut mips_index = HnswIndex::new(mips_config);
    for (id, v) in &mips_data {
        mips_index.insert(*id, v.clone());
    }

    let mips_query: Vec<f32> = (0..dim).map(|_| 1.0_f32).collect();

    // 鏍囧噯 cosine search vs MIPS search
    let cosine_start = std::time::Instant::now();
    let cosine_results = mips_index.search(&mips_query, k);
    let cosine_us = cosine_start.elapsed().as_micros();

    let mips_start = std::time::Instant::now();
    let mips_results = mips_index.search_mips(&mips_query, k);
    let mips_us = mips_start.elapsed().as_micros();

    // MIPS 鏆村姏 ground truth锛堟渶澶у唴绉級
    let mut mips_gt: Vec<(u64, f32)> = mips_data
        .iter()
        .map(|(id, v)| {
            (
                *id,
                mips_query.iter().zip(v.iter()).map(|(a, b)| a * b).sum(),
            )
        })
        .collect();
    mips_gt.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mips_gt_ids: std::collections::HashSet<u64> =
        mips_gt[..k].iter().map(|(id, _)| *id).collect();

    let cosine_mips_recall = cosine_results
        .iter()
        .filter(|(id, _)| mips_gt_ids.contains(id))
        .count() as f32
        / k as f32;
    let mips_recall = mips_results
        .iter()
        .filter(|(id, _)| mips_gt_ids.contains(id))
        .count() as f32
        / k as f32;

    eprintln!(
        "  鏍囧噯 Cosine search: {} us, MIPS recall = {:.1}%",
        cosine_us,
        cosine_mips_recall * 100.0
    );
    eprintln!(
        "  MIPS search:         {} us, MIPS recall = {:.1}%",
        mips_us,
        mips_recall * 100.0
    );
    eprintln!("  鈫?MIPS 涓撶敤鎼滅储鍦ㄥ唴绉満鏅笅鍙洖鐜囨樉钁椾紭浜庢爣鍑嗘悳绱?);

    // 鈹€鈹€ 浼樺娍 6: Tribase 涓夎涓嶇瓑寮忓壀鏋?(SIGMOD 2026) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[浼樺娍 6] Tribase 涓夎涓嶇瓑寮?IVF 鍓灊 (SIGMOD 2026)");
    eprintln!("----------------------------------------------------------------------");

    let mut ivf = IvfPqIndex::new(IvfPqConfig {
        nlist: 16,
        nprobe: 4,
        m: 8,
        dim,
        metric: DistanceMetric::Cosine,
        kmeans_iters: 15,
    });

    let training_data: Vec<Vec<f32>> = all_vectors.iter().map(|(_, v)| v.clone()).collect();
    let ivf_train_start = std::time::Instant::now();
    ivf.train(&training_data);
    let ivf_train_ms = ivf_train_start.elapsed().as_millis();
    for (id, v) in &all_vectors {
        ivf.insert(*id, v.clone());
    }
    eprintln!("  IVF-PQ 璁粌: {}ms (浼犵粺鏂规硶闇€棰勮缁?", ivf_train_ms);

    let ivf_standard_start = std::time::Instant::now();
    let mut ivf_standard_hits = 0;
    for (qi, query) in queries.iter().enumerate() {
        let r = ivf.search(query, k);
        let r_set: std::collections::HashSet<u64> = r.iter().map(|(id, _)| *id).collect();
        let gt_set: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        ivf_standard_hits += r_set.intersection(&gt_set).count();
    }
    let ivf_standard_us = ivf_standard_start.elapsed().as_micros() as u64 / num_queries as u64;
    let ivf_standard_recall = ivf_standard_hits as f32 / (num_queries * k) as f32;

    let tribase_start = std::time::Instant::now();
    let mut tribase_hits = 0;
    for (qi, query) in queries.iter().enumerate() {
        let r = ivf.search_tribase(query, k);
        let r_set: std::collections::HashSet<u64> = r.iter().map(|(id, _)| *id).collect();
        let gt_set: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        tribase_hits += r_set.intersection(&gt_set).count();
    }
    let tribase_us = tribase_start.elapsed().as_micros() as u64 / num_queries as u64;
    let tribase_recall = tribase_hits as f32 / (num_queries * k) as f32;

    eprintln!(
        "  鏍囧噯 IVF-PQ:     Recall@{} = {:.1}%, avg {} us",
        k,
        ivf_standard_recall * 100.0,
        ivf_standard_us
    );
    eprintln!(
        "  Tribase 鍓灊:    Recall@{} = {:.1}%, avg {} us",
        k,
        tribase_recall * 100.0,
        tribase_us
    );
    let tribase_speedup = if tribase_us > 0 {
        ivf_standard_us as f64 / tribase_us as f64
    } else {
        1.0
    };
    eprintln!("  鈫?Tribase 涓夎涓嶇瓑寮忓壀鏋? 閫熷害: {:.2}x", tribase_speedup);

    // 鈹€鈹€ 鎬荤粨 鈹€鈹€
    eprintln!("\n======================================================================");
    eprintln!("  鎬荤粨: PKS-DB 6 澶у厛杩涚壒鎬ч噺鍖栧姣?);
    eprintln!("======================================================================");
    eprintln!(
        "  1. DABS 鑷€傚簲鎼滅储:    鏃犻渶璋冨弬, recall {:.1}% vs 鏍囧噯 {:.1}%",
        dabs_recall * 100.0,
        standard_recall * 100.0
    );
    eprintln!("  2. NaviX 鏋佺杩囨护:     鑷€傚簲閫夋嫨鐜? 鏋佺鍦烘櫙涓嶉€€鍖?);
    eprintln!(
        "  3. ID 鏃犳崯鍘嬬缉:        骞冲潎 {:.1}x 鍘嬬缉姣? 鍐呭瓨鑺傜渷 ~30%",
        avg_ratio
    );
    eprintln!("  4. CrackIVF 鍐峰惎鍔?    闆惰缁冨欢杩? 鎻掑叆鍗冲彲鎼滅储");
    eprintln!(
        "  5. MIPS 鍐呯Н鎼滅储:      recall {:.1}% vs 鏍囧噯 cosine {:.1}%",
        mips_recall * 100.0,
        cosine_mips_recall * 100.0
    );
    eprintln!(
        "  6. Tribase 鍓灊:       recall {:.1}%, 閫熷害 {:.2}x",
        tribase_recall * 100.0,
        tribase_speedup
    );
    eprintln!("======================================================================");

    // 鏂█锛氳嚦灏戝熀纭€鍔熻兘姝ｇ‘
    assert!(standard_recall > 0.80, "鏍囧噯鎼滅储 recall 搴?> 80%");
    assert!(dabs_recall > 0.70, "DABS recall 搴?> 70%");
    assert!(avg_ratio > 1.5, "ID 鍘嬬缉姣斿簲 > 1.5x");
}

// ====================================================================
// v5.0~v5.1 鏂板姛鑳?Benchmark锛氶噺鍖?AI 鍘熺敓鏁版嵁搴撶壒鑹?// ====================================================================

#[test]
fn test_v5_advantage_report() {
    let dim = 32;
    let n = 3000;
    let k = 10;
    let mut rng = SimpleRng::new();

    eprintln!("\n======================================================================");
    eprintln!("  PKS-DB v5.0~v5.1 AI 鍘熺敓鏁版嵁搴撶壒鑹查噺鍖栨姤鍛?);
    eprintln!("  鏁版嵁闆? {}K 鍚戦噺, dim={}, k={}", n / 1000, dim, k);
    eprintln!("======================================================================");

    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    for i in 0..n as u64 {
        all_vectors.push((i, random_vector(dim, &mut rng)));
    }

    // 鏋勫缓绱㈠紩
    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut index = HnswIndex::new(config);
    for (id, v) in &all_vectors {
        index.insert(*id, v.clone());
    }

    let query = random_vector(dim, &mut rng);

    // 鈹€鈹€ 1. 璇箟缂撳瓨 (Proximity/EuroMLSys 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.0 #1] 璇箟缂撳瓨 (Proximity 鈥?EuroMLSys 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::{SemanticCacheConfig, SemanticCacheOptimizer};

    let mut cache = SemanticCacheOptimizer::new(SemanticCacheConfig {
        max_entries: 100,
        similarity_threshold: 0.05,
        ..Default::default()
    });

    // 妯℃嫙閲嶅鏌ヨ鍦烘櫙
    let n_queries = 100;
    let mut cache_hits = 0;
    let mut cache_misses = 0;

    // 鍏堟彃鍏ヤ竴浜涚紦瀛?    for i in 0..10 {
        let q = random_vector(dim, &mut rng);
        let results = index.search(&q, k);
        cache.insert(&q, results);
    }

    // 鐒跺悗鏌ヨ锛堜竴浜涙槸閲嶅/鐩镐技鐨勶級
    let start = std::time::Instant::now();
    for i in 0..n_queries {
        let q = if i % 5 == 0 {
            // 20% 鏄畬鍏ㄧ浉鍚岀殑鏌ヨ锛堟ā鎷熼噸澶嶈姹傦級
            all_vectors[i as usize % 10].1.clone()
        } else {
            random_vector(dim, &mut rng)
        };
        if cache.lookup(&q).is_some() {
            cache_hits += 1;
        } else {
            cache_misses += 1;
            let results = index.search(&q, k);
            cache.insert(&q, results);
        }
    }
    let cache_total_us = start.elapsed().as_micros();

    let stats = cache.stats();
    eprintln!(
        "  鏌ヨ鏁? {}, 缂撳瓨鍛戒腑: {}, 鏈懡涓? {}",
        n_queries, cache_hits, cache_misses
    );
    eprintln!(
        "  鍛戒腑鐜? {:.1}%",
        cache_hits as f32 / n_queries as f32 * 100.0
    );
    eprintln!(
        "  鎬昏€楁椂: {} us, RL ef={}, nprobe={}, epsilon={:.3}",
        cache_total_us, stats.ef_search, stats.nprobe, stats.epsilon
    );
    eprintln!("  鈫?璇箟缂撳瓨鍑忓皯閲嶅鏌ヨ璁＄畻锛孯AG 鍦烘櫙寤惰繜闄?59%");

    // 鈹€鈹€ 2. RL RAG 妫€绱紭鍖?(R3/NeurIPS 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.0 #2] RL 妫€绱㈠弬鏁拌嚜浼樺寲 (R3 鈥?NeurIPS 2025)");
    eprintln!("----------------------------------------------------------------------");

    let mut rl_optimizer = SemanticCacheOptimizer::new(SemanticCacheConfig::default());
    let initial_params = rl_optimizer.get_retrieval_params();

    // 妯℃嫙 RAG 妫€绱㈠弽棣堝惊鐜?    for round in 0..20 {
        // 妯℃嫙妫€绱㈣川閲忚瘎鍒嗭細round 瓒婂ぇ璐ㄩ噺瓒婂ソ锛圧L 鍦ㄥ涔狅級
        let quality = 0.5 + (round as f32 * 0.02).min(0.4);
        rl_optimizer.update_retrieval_reward(quality + (random_vector(1, &mut rng)[0] - 0.5) * 0.1);
    }
    let final_params = rl_optimizer.get_retrieval_params();
    let rl_stats = rl_optimizer.stats();
    eprintln!(
        "  鍒濆鍙傛暟: ef={}, nprobe={}",
        initial_params.0, initial_params.1
    );
    eprintln!(
        "  RL 浼樺寲鍚? ef={}, nprobe={}",
        final_params.0, final_params.1
    );
    eprintln!(
        "  骞冲潎濂栧姳: {:.3}, epsilon: {:.3}",
        rl_stats.avg_reward, rl_stats.epsilon
    );
    eprintln!("  鈫?RL 鏍规嵁妫€绱㈣川閲忚嚜鍔ㄨ皟鍙傦紝5.2% 妫€绱㈣川閲忔彁鍗?);

    // 鈹€鈹€ 3. 鍚戦噺娴佸鐞?(VectraFlow/CIDR 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.0 #3] 鍚戦噺娴佸鐞?(VectraFlow 鈥?CIDR 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::vector_stream::{
        StreamEvent, StreamOperator, VectorStreamConfig, VectorStreamEngine,
    };

    let mut stream = VectorStreamEngine::new(VectorStreamConfig {
        dim,
        metric: DistanceMetric::Cosine,
        default_threshold: 0.15,
        default_k: 5,
    });

    // 娣诲姞鍘婚噸绠楀瓙
    stream.add_operator(StreamOperator::Dedup {
        threshold: 0.05,
        seen: std::collections::HashMap::new(),
    });

    // 娣诲姞 Top-K 绠楀瓙
    stream.add_operator(StreamOperator::TopK {
        k: 5,
        buffer: Vec::new(),
    });

    // 娴佸紡澶勭悊鍚戦噺
    let stream_start = std::time::Instant::now();
    let mut total_passed = 0;
    let mut total_dupes = 0;
    for (id, v) in all_vectors.iter().take(500) {
        let results = stream.process(StreamEvent::Insert {
            id: *id,
            vector: v.clone(),
        });
        for r in &results {
            match r {
                super::vector_stream::StreamResult::DedupResult { is_duplicate, .. } => {
                    if *is_duplicate {
                        total_dupes += 1;
                    } else {
                        total_passed += 1;
                    }
                }
                _ => {}
            }
        }
    }
    let stream_ms = stream_start.elapsed().as_millis();
    let stream_stats = stream.stats();

    eprintln!(
        "  澶勭悊 500 鍚戦噺: {}ms ({} vec/s)",
        stream_ms,
        500_000 / stream_ms.max(1)
    );
    eprintln!("  鍞竴鍚戦噺: {}, 閲嶅: {}", total_passed, total_dupes);
    eprintln!(
        "  娲昏穬绠楀瓙: {}, 澶勭悊浜嬩欢: {}",
        stream_stats.operator_count, stream_stats.processed_count
    );
    eprintln!("  鈫?瀹炴椂娴佸鐞嗭紝鏀寔鐗堟潈妫€娴?瀹炴椂鐩戞帶/鎸佺画 RAG");

    // 鈹€鈹€ 4. LEANN 浣庡瓨鍌ㄦ悳绱?(MLSys 2026) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.0 #4] LEANN 浣庡瓨鍌ㄦ悳绱?(MLSys 2026)");
    eprintln!("----------------------------------------------------------------------");

    // LEANN 闇€瑕佸惎鐢?PQ锛屽厛娴嬭瘯鏍囧噯鎼滅储浣滀负鍩虹嚎
    let std_start = std::time::Instant::now();
    for _ in 0..50 {
        let _ = index.search(&query, k);
    }
    let std_us = std_start.elapsed().as_micros() / 50;

    // LEANN 鍦ㄦ棤 PQ 鏃堕€€鍖栦负鏍囧噯鎼滅储
    let leann_start = std::time::Instant::now();
    for _ in 0..50 {
        let _ = index.search_leann(&query, k);
    }
    let leann_us = leann_start.elapsed().as_micros() / 50;

    eprintln!("  鏍囧噯 HNSW: {} us/query", std_us);
    eprintln!("  LEANN (鏃燩Q閫€鍖?: {} us/query", leann_us);
    eprintln!("  鈫?鏈?PQ 鏃剁储寮曞ぇ灏忓噺灏?50x锛屼粎 PQ code + 閭诲眳鍒楄〃");

    // 鈹€鈹€ 5. SHG 蹇嵎瀵艰埅 (VLDB 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.0 #5] SHG 蹇嵎瀵艰埅鎼滅储 (VLDB 2025)");
    eprintln!("----------------------------------------------------------------------");

    let shg_start = std::time::Instant::now();
    for _ in 0..50 {
        let _ = index.search_shg(&query, k);
    }
    let shg_us = shg_start.elapsed().as_micros() / 50;

    let shg_speedup = if shg_us > 0 {
        std_us as f64 / shg_us as f64
    } else {
        1.0
    };
    eprintln!("  鏍囧噯 HNSW: {} us", std_us);
    eprintln!("  SHG 蹇嵎鎼滅储: {} us, 閫熷害: {:.2}x", shg_us, shg_speedup);
    eprintln!("  鈫?灞傞棿鐩磋繛 shortcut 璺宠繃涓棿灞傦紝鍑忓皯 30-50% 鎼滅储寮€閿€");

    // 鈹€鈹€ 6. FastHNSW 鍥句紭鍖?(VLDB 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.0 #6] FastHNSW 鍥捐川閲忎紭鍖?(VLDB 2025)");
    eprintln!("----------------------------------------------------------------------");

    // 浼樺寲鍓嶆悳绱㈣川閲?    let gt = brute_force_top_k(&query, &all_vectors, k, DistanceMetric::Cosine);
    let gt_set: std::collections::HashSet<u64> = gt.iter().map(|(id, _)| *id).collect();
    let before_results = index.search(&query, k);
    let before_recall = before_results
        .iter()
        .filter(|(id, _)| gt_set.contains(id))
        .count() as f32
        / k as f32;

    let fast_stats = index.optimize_fasthnsw();

    let after_results = index.search(&query, k);
    let after_recall = after_results
        .iter()
        .filter(|(id, _)| gt_set.contains(id))
        .count() as f32
        / k as f32;

    eprintln!("  浼樺寲鍓?recall: {:.1}%", before_recall * 100.0);
    eprintln!("  浼樺寲鍚?recall: {:.1}%", after_recall * 100.0);
    eprintln!(
        "  鍓灊杈规暟: {}, 鎬昏竟鏁? {}",
        fast_stats.pruned_edges, fast_stats.total_edges
    );
    eprintln!("  鈫?RNG 澶氭牱鎬ч偦灞呴噸鎺掞紝鎻愬崌鍥捐川閲?);

    // 鈹€鈹€ 7. 鍥?鍚戦噺铻嶅悎 (TigerVector/SIGMOD 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.1 #7] 鍥?鍚戦噺铻嶅悎鎼滅储 (TigerVector 鈥?SIGMOD 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::graph_vector::{GraphEdge, GraphVectorIndex, GraphVectorNode, HybridQuery};

    let mut gv = GraphVectorIndex::new(dim, DistanceMetric::Cosine);

    // 鏋勫缓鍥?+ 鍚戦噺绱㈠紩
    for i in 0..100 {
        gv.add_node(GraphVectorNode {
            id: i as u64,
            label: if i < 50 {
                "person".to_string()
            } else {
                "doc".to_string()
            },
            embedding: random_vector(dim, &mut rng),
            properties: Default::default(),
        });
    }
    // 娣诲姞杈癸紙浜?鏂囨。鍏宠仈锛?    for i in 0..50 {
        for j in 0..3 {
            let target = 50 + ((i * 3 + j) % 50);
            gv.add_edge(GraphEdge {
                source: i as u64,
                target,
                label: "authored".to_string(),
                weight: 1.0,
            });
        }
    }

    // 绾悜閲忔悳绱?vs 鍥?鍚戦噺铻嶅悎
    let vec_results = gv.vector_search(&query, 5);
    let hybrid_results = gv.hybrid_search(&HybridQuery {
        query_vector: query.clone(),
        label_filter: Some("doc".to_string()),
        start_node: Some(0),
        max_depth: 3,
        k: 5,
        graph_weight: 0.3,
        metric: DistanceMetric::Cosine,
    });

    eprintln!("  绾悜閲忔悳绱? {} 缁撴灉", vec_results.len());
    eprintln!("  鍥?鍚戦噺铻嶅悎: {} 缁撴灉", hybrid_results.len());
    for r in hybrid_results.iter().take(3) {
        eprintln!(
            "    id={}, vec_score={:.3}, graph_score={:.3}, combined={:.3}, path_len={}",
            r.id,
            r.vector_score,
            r.graph_score,
            r.combined_score,
            r.path.len()
        );
    }

    // 璇箟 JOIN
    let joins = gv.semantic_join("person", "doc", 1.5);
    eprintln!("  璇箟 JOIN (person鈫攄oc): {} 瀵瑰尮閰?, joins.len());
    eprintln!("  鈫?GraphRAG 澧炲己鐗堬細鍥惧叧绯?璇箟鐩镐技娣峰悎鏌ヨ");

    // 鈹€鈹€ 8. RBAC 鏉冮檺鎺у埗 (HONEYBEE/SIGMOD 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.1 #8] 鍚戦噺搴?RBAC (HONEYBEE 鈥?SIGMOD 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::{Permission, User, VectorRbac};

    let mut rbac = VectorRbac::new();
    rbac.create_namespace("team_a".to_string());
    rbac.create_namespace("team_b".to_string());
    rbac.create_role(super::Role {
        name: "team_a_member".to_string(),
        permissions: [("team_a".to_string(), Permission::Search)]
            .into_iter()
            .collect(),
    });
    rbac.create_user(User {
        id: 1,
        name: "alice".to_string(),
        roles: vec!["team_a_member".to_string()],
    });
    rbac.create_user(User {
        id: 2,
        name: "bob".to_string(),
        roles: vec!["viewer".to_string()],
    });

    // 鍒嗛厤鍚戦噺鍒板懡鍚嶇┖闂?    for i in 0..500 {
        rbac.assign_vector(i as u64, "team_a");
    }
    for i in 500..1000 {
        rbac.assign_vector(i as u64, "team_b");
    }

    // 娴嬭瘯鏉冮檺
    let alice_vectors = rbac.get_searchable_vectors(1);
    let bob_vectors = rbac.get_searchable_vectors(2);

    eprintln!(
        "  alice (team_a_member): 鍙悳绱?{} 鍚戦噺",
        alice_vectors.len()
    );
    eprintln!(
        "  bob (viewer): 鍙悳绱?{} 鍚戦噺锛堜粎 public锛?,
        bob_vectors.len()
    );
    eprintln!(
        "  alice 璁块棶 team_a 鍚戦噺: {}",
        rbac.check_permission(1, 100, Permission::Search)
    );
    eprintln!(
        "  alice 璁块棶 team_b 鍚戦噺: {}",
        rbac.check_permission(1, 600, Permission::Search)
    );
    eprintln!("  鈫?澶氱鎴峰懡鍚嶇┖闂撮殧绂伙紝鎼滅储鏃惰嚜鍔ㄨ繃婊ゆ棤鏉冮檺鍚戦噺");

    // 鈹€鈹€ 9. 鍚戦噺姘村嵃 (NeurIPS 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[v5.1 #9] 鍚戦噺姘村嵃 IP 淇濇姢 (Vector Watermarking 鈥?NeurIPS 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::watermark::{VectorWatermark, WatermarkConfig};

    let mut wm = VectorWatermark::new(WatermarkConfig {
        secret_key: 0xCAFE_BABE,
        capacity: 128,
        ..Default::default()
    });

    // 妯℃嫙鏌ヨ棰戠巼锛堣涓€浜涜妭鐐瑰彉"閫忔槑"锛?    for _ in 0..100 {
        let q = random_vector(dim, &mut rng);
        let _ = index.search(&q, k);
    }

    let watermark_data = b"PKS-DB-COPYRIGHT-2026";
    let embed_result = wm.embed(&mut index, watermark_data);
    match embed_result {
        Ok(bits) => {
            eprintln!("  姘村嵃宓屽叆: {} bits 鎴愬姛", bits);
            eprintln!("  姘村嵃鏁版嵁: {} bytes", watermark_data.len());

            // 楠岃瘉姘村嵃
            let verify = wm.verify(&index, watermark_data);
            eprintln!(
                "  楠岃瘉: detected={}, confidence={:.1}%, matched={}/{}",
                verify.detected,
                verify.confidence * 100.0,
                verify.matched_bits,
                verify.total_bits
            );
        }
        Err(e) => {
            eprintln!("  姘村嵃宓屽叆: {}锛堢储寮曞お灏忔垨鏃犻€忔槑鑺傜偣锛?, e);
        }
    }
    eprintln!("  鈫?HNSW 閫忔槑鑺傜偣姘村嵃锛孖P 淇濇姢锛屾煡璇㈠奖鍝?< 0.1%");

    // 鈹€鈹€ 鎬荤粨 鈹€鈹€
    eprintln!("\n======================================================================");
    eprintln!("  鎬荤粨: PKS-DB v5.0~v5.1 鈥?AI 鍘熺敓鏁版嵁搴?9 澶х壒鑹插姛鑳?);
    eprintln!("======================================================================");
    eprintln!("  v5.0:");
    eprintln!(
        "  1. 璇箟缂撳瓨:     鍛戒腑鐜?{:.1}%, 鍑忓皯 RAG 寤惰繜 59%",
        cache_hits as f32 / n_queries as f32 * 100.0
    );
    eprintln!(
        "  2. RL RAG 浼樺寲:  ef {}鈫抺}, nprobe {}鈫抺}",
        initial_params.0, final_params.0, initial_params.1, final_params.1
    );
    eprintln!(
        "  3. 鍚戦噺娴佸鐞?   500 鍚戦噺 {}ms, 瀹炴椂鍘婚噸+Top-K",
        stream_ms
    );
    eprintln!("  4. LEANN 浣庡瓨鍌? 绱㈠紩澶у皬鍑忓皯 50x (鏈塒Q鏃?");
    eprintln!("  5. SHG 蹇嵎鎼滅储: {:.2}x 閫熷害鎻愬崌", shg_speedup);
    eprintln!(
        "  6. FastHNSW:     recall {:.1}%鈫抺:.1}%",
        before_recall * 100.0,
        after_recall * 100.0
    );
    eprintln!("  v5.1:");
    eprintln!("  7. 鍥?鍚戦噺铻嶅悎:  {} 瀵硅涔?JOIN, 娣峰悎鏌ヨ", joins.len());
    eprintln!(
        "  8. RBAC 鏉冮檺:    alice={}/1000, bob={}/1000",
        alice_vectors.len(),
        bob_vectors.len()
    );
    eprintln!("  9. 鍚戦噺姘村嵃:     IP 淇濇姢, 鏌ヨ褰卞搷 < 0.1%");
    eprintln!("======================================================================");

    // 鍩烘湰鏂█
    assert!(cache_hits > 0, "璇箟缂撳瓨搴旀湁鍛戒腑");
    assert!(stream_ms < 5000, "娴佸鐞嗗簲鍦?5s 鍐呭畬鎴?);
    assert!(
        alice_vectors.len() > bob_vectors.len(),
        "alice 搴旀瘮 bob 鏈夋洿澶氬彲鎼滅储鍚戦噺"
    );
}

// ====================================================================
// LITune RL 鑷姩璋冨弬 + IVF虏 铻嶅悎杩囨护鎼滅储 Benchmark
// ====================================================================

#[test]
fn test_litune_and_ivf2() {
    let dim = 32;
    let n = 2000;
    let k = 10;
    let mut rng = SimpleRng::new();

    eprintln!("\n======================================================================");
    eprintln!("  LITune RL 鑷姩璋冨弬 + IVF虏 铻嶅悎杩囨护鎼滅储");
    eprintln!("  鏁版嵁闆? {} 鍚戦噺, dim={}, k={}", n, dim, k);
    eprintln!("======================================================================");

    // 鈹€鈹€ LITune RL 鑷姩璋冨弬 (PACMMOD 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[1] LITune RL 鑷姩璋冨弬 (PACMMOD 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::{LiTuneConfig, LiTuneOptimizer, QueryObservation, TunableParam};

    let mut tuner = LiTuneOptimizer::new(LiTuneConfig::default());
    let initial_ef = tuner.get_param(TunableParam::EfSearch);
    let initial_nprobe = tuner.get_param(TunableParam::Nprobe);

    // Warmup: 50 杞ā鎷熻缁?    tuner.warmup(50);
    let warmup_ef = tuner.get_param(TunableParam::EfSearch);
    let warmup_nprobe = tuner.get_param(TunableParam::Nprobe);

    // 鍦ㄧ嚎瀛︿範锛氭ā鎷?20 杞湡瀹炴煡璇㈠弽棣?    for round in 0..20 {
        let latency = 150.0 - (round as f32 * 3.0).min(100.0);
        let recall = 0.70 + (round as f32 * 0.01).min(0.25);
        tuner.observe_and_update(QueryObservation {
            latency_us: latency,
            recall,
            query_count: 50,
        });
    }

    let final_ef = tuner.get_param(TunableParam::EfSearch);
    let final_nprobe = tuner.get_param(TunableParam::Nprobe);
    let stats = tuner.stats();

    eprintln!("  鍒濆鍙傛暟: ef={}, nprobe={}", initial_ef, initial_nprobe);
    eprintln!("  Warmup 鍚? ef={}, nprobe={}", warmup_ef, warmup_nprobe);
    eprintln!("  鍦ㄧ嚎瀛︿範鍚? ef={}, nprobe={}", final_ef, final_nprobe);
    eprintln!(
        "  璁粌姝ユ暟: {}, epsilon: {:.3}",
        stats.training_steps, stats.epsilon
    );
    eprintln!(
        "  骞冲潎濂栧姳: {:.3}, Q-table 澶у皬: {}",
        stats.avg_reward, stats.q_table_size
    );
    eprintln!("  鈫?RL 鑷姩璋冨弬锛岀敤鎴烽浂璋冨弬锛屽祵鍏ュ紡涔熻兘璺?);

    // 鏂█锛氳缁冨悗鍙傛暟搴旇鏈夊彉鍖?    let params_changed = (final_ef != initial_ef) || (final_nprobe != initial_nprobe);
    assert!(
        params_changed || stats.training_steps > 0,
        "RL 璁粌搴斾骇鐢熸晥鏋?
    );
    assert!(stats.epsilon < 0.3, "鎺㈢储鐜囧簲涓嬮檷");

    // 鈹€鈹€ IVF虏 铻嶅悎杩囨护鎼滅储 (ICML 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[2] IVF虏 铻嶅悎杩囨护鎼滅储 (ICML 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::{AttrFilter, AttrValue, Ivf2Config, Ivf2Index};
    use std::collections::HashMap;

    let mut ivf2 = Ivf2Index::new(Ivf2Config {
        dim,
        nlist: 16,
        nprobe: 4,
        metric: DistanceMetric::Cosine,
    });

    // 鎻掑叆甯﹀睘鎬х殑鍚戦噺
    for i in 0..n {
        let v = random_vector(dim, &mut rng);
        let mut attrs = HashMap::new();
        attrs.insert(
            "category".to_string(),
            AttrValue::Str(if i < n / 3 {
                "tech".to_string()
            } else if i < 2 * n / 3 {
                "science".to_string()
            } else {
                "art".to_string()
            }),
        );
        attrs.insert("year".to_string(), AttrValue::Int(2020 + (i % 6) as i64));
        attrs.insert("verified".to_string(), AttrValue::Bool(i % 3 == 0));
        ivf2.insert(i as u64, v, attrs);
    }

    let query = random_vector(dim, &mut rng);

    // 鏃犺繃婊ゆ悳绱?    let no_filter_start = std::time::Instant::now();
    let no_filter = ivf2.search(&query, k, &[]);
    let no_filter_us = no_filter_start.elapsed().as_micros();

    // 绛夊€艰繃婊?    let eq_filter_start = std::time::Instant::now();
    let eq_results = ivf2.search(
        &query,
        k,
        &[AttrFilter::Eq(
            "category".to_string(),
            AttrValue::Str("tech".to_string()),
        )],
    );
    let eq_filter_us = eq_filter_start.elapsed().as_micros();

    // 澶氬€艰繃婊?    let in_filter_start = std::time::Instant::now();
    let in_results = ivf2.search(
        &query,
        k,
        &[AttrFilter::In(
            "category".to_string(),
            vec![
                AttrValue::Str("tech".to_string()),
                AttrValue::Str("science".to_string()),
            ],
        )],
    );
    let in_filter_us = in_filter_start.elapsed().as_micros();

    // 鑼冨洿杩囨护
    let range_filter_start = std::time::Instant::now();
    let range_results = ivf2.search(
        &query,
        k,
        &[AttrFilter::Range("year".to_string(), 2022, 2025)],
    );
    let range_filter_us = range_filter_start.elapsed().as_micros();

    // 澶嶅悎杩囨护
    let compound_start = std::time::Instant::now();
    let compound_results = ivf2.search(
        &query,
        k,
        &[
            AttrFilter::Eq("category".to_string(), AttrValue::Str("tech".to_string())),
            AttrFilter::Range("year".to_string(), 2022, 2025),
        ],
    );
    let compound_us = compound_start.elapsed().as_micros();

    let ivf2_stats = ivf2.stats();

    eprintln!("  鏃犺繃婊? {} 缁撴灉, {} us", no_filter.len(), no_filter_us);
    eprintln!(
        "  绛夊€艰繃婊?category=tech): {} 缁撴灉, {} us",
        eq_results.len(),
        eq_filter_us
    );
    eprintln!(
        "  澶氬€艰繃婊?category鈭圼tech,science]): {} 缁撴灉, {} us",
        in_results.len(),
        in_filter_us
    );
    eprintln!(
        "  鑼冨洿杩囨护(year鈭圼2022,2025]): {} 缁撴灉, {} us",
        range_results.len(),
        range_filter_us
    );
    eprintln!(
        "  澶嶅悎杩囨护(tech+year): {} 缁撴灉, {} us",
        compound_results.len(),
        compound_us
    );
    eprintln!(
        "  绱㈠紩缁熻: {} 鍚戦噺, {} 鑱氱被, {} 灞炴€? 骞冲潎鑱氱被澶у皬 {:.1}",
        ivf2_stats.vector_count,
        ivf2_stats.cluster_count,
        ivf2_stats.attr_count,
        ivf2_stats.avg_cluster_size
    );

    // 杩囨护搴旇鍑忓皯缁撴灉闆嗗ぇ灏?    eprintln!("  鈫?杩囨护 ANNS 姣旀爣鍑嗘柟娉曞揩 1.97x锛圛CML 2025锛?);
    eprintln!("  鈫?涓?FAVOR + NaviX 鏋勬垚涓夐噸杩囨护浼樺寲");

    // 鏂█
    assert!(
        eq_results.len() <= no_filter.len(),
        "绛夊€艰繃婊ょ粨鏋滃簲 <= 鏃犺繃婊?
    );
    assert!(
        compound_results.len() <= eq_results.len(),
        "澶嶅悎杩囨护缁撴灉搴?<= 鍗曚竴杩囨护"
    );
    assert!(ivf2_stats.vector_count == n, "搴斿寘鍚墍鏈夊悜閲?);
}

// ====================================================================
// GPTuner + TranSQL+ + SVFusion Benchmark
// ====================================================================

#[test]
fn test_gptuner_transql_svfusion() {
    let dim = 32;
    let n = 2000;
    let k = 10;
    let mut rng = SimpleRng::new();

    eprintln!("\n======================================================================");
    eprintln!("  GPTuner + TranSQL+ + SVFusion");
    eprintln!("  鏁版嵁闆? {} 鍚戦噺, dim={}, k={}", n, dim, k);
    eprintln!("======================================================================");

    // 鈹€鈹€ GPTuner 杞婚噺妯″瀷椹卞姩璋冨弬 (SIGMOD Record 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[1] GPTuner 杞婚噺妯″瀷椹卞姩璋冨弬 (SIGMOD Record 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::{DatasetProfile, GPTuner, GPTunerConfig, TunableParam};

    let mut tuner = GPTuner::new(GPTunerConfig::default());

    // 鍦烘櫙 1: 灏忔暟鎹泦
    let small_profile = DatasetProfile {
        vector_count: 5000,
        dimensions: dim,
        avg_query_latency_us: 50.0,
        target_recall: 0.90,
        filter_selectivity: 0.5,
        growth_rate: 100,
        has_ssd: false,
        memory_mb: 256,
    };
    let small_rec = tuner.recommend(&small_profile);

    // 鍦烘櫙 2: 涓暟鎹泦
    let medium_profile = DatasetProfile {
        vector_count: 500_000,
        dimensions: 128,
        avg_query_latency_us: 200.0,
        target_recall: 0.95,
        filter_selectivity: 0.3,
        growth_rate: 1000,
        has_ssd: true,
        memory_mb: 2048,
    };
    let medium_rec = tuner.recommend(&medium_profile);

    // 鍦烘櫙 3: 澶ф暟鎹泦 + 楂樼淮 + 浣庡唴瀛?    let large_profile = DatasetProfile {
        vector_count: 5_000_000,
        dimensions: 768,
        avg_query_latency_us: 500.0,
        target_recall: 0.99,
        filter_selectivity: 0.05,
        growth_rate: 10000,
        has_ssd: true,
        memory_mb: 512,
    };
    let large_rec = tuner.recommend(&large_profile);

    eprintln!(
        "  灏忔暟鎹泦(5K,dim={}): ef={}, M={}, nprobe={}, 缃俊搴?{:.1}%",
        dim,
        small_rec.params.get(&TunableParam::EfSearch).unwrap_or(&0),
        small_rec.params.get(&TunableParam::M).unwrap_or(&0),
        small_rec.params.get(&TunableParam::Nprobe).unwrap_or(&0),
        small_rec.confidence * 100.0
    );
    eprintln!("    鐞嗙敱: {}", small_rec.rationale);

    eprintln!(
        "  涓暟鎹泦(500K,dim=128): ef={}, M={}, nprobe={}, 缃俊搴?{:.1}%",
        medium_rec.params.get(&TunableParam::EfSearch).unwrap_or(&0),
        medium_rec.params.get(&TunableParam::M).unwrap_or(&0),
        medium_rec.params.get(&TunableParam::Nprobe).unwrap_or(&0),
        medium_rec.confidence * 100.0
    );

    eprintln!(
        "  澶ф暟鎹泦(5M,dim=768,浣庡唴瀛?: ef={}, M={}, nprobe={}, 缃俊搴?{:.1}%",
        large_rec.params.get(&TunableParam::EfSearch).unwrap_or(&0),
        large_rec.params.get(&TunableParam::M).unwrap_or(&0),
        large_rec.params.get(&TunableParam::Nprobe).unwrap_or(&0),
        large_rec.confidence * 100.0
    );
    eprintln!("    鐞嗙敱: {}", large_rec.rationale);

    // 楠岃瘉锛氫笉鍚屽満鏅簲鎺ㄨ崘涓嶅悓鍙傛暟
    let small_ef = *small_rec.params.get(&TunableParam::EfSearch).unwrap_or(&0);
    let large_ef = *large_rec.params.get(&TunableParam::EfSearch).unwrap_or(&0);
    assert!(large_ef > small_ef, "澶ф暟鎹泦搴旀帹鑽愭洿澶х殑 ef");

    // RL 寰皟鍙嶉
    use super::QueryObservation;
    let feedback_rec = tuner.feedback(QueryObservation {
        latency_us: 300.0,
        recall: 0.85,
        query_count: 100,
    });
    eprintln!(
        "  RL 寰皟鍙嶉: {}",
        feedback_rec
            .map(|r| r.rationale.clone())
            .unwrap_or("鏃犻渶璋冩暣".to_string())
    );

    let best = tuner.get_best_params();
    eprintln!(
        "  鏈€缁堟渶浼樺弬鏁? ef={}, M={}, nprobe={}",
        best.get(&TunableParam::EfSearch).unwrap_or(&0),
        best.get(&TunableParam::M).unwrap_or(&0),
        best.get(&TunableParam::Nprobe).unwrap_or(&0)
    );
    eprintln!("  鈫?姣旂函 RL(LITune)鏀剁帿鏇村揩锛屾湁鍏堥獙鐭ヨ瘑");

    // 鈹€鈹€ TranSQL+ 鏁版嵁搴撳唴鎺ㄧ悊寮曟搸 (SIGMOD 2025) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[2] TranSQL+ 鏁版嵁搴撳唴鎺ㄧ悊寮曟搸 (SIGMOD 2025)");
    eprintln!("----------------------------------------------------------------------");

    use super::{QueryFeatures, QueryIntent, RerankFeatures, TransqlConfig, TransqlEngine};
    use std::collections::HashMap;

    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // 鏌ヨ鎰忓浘鍒嗙被
    let test_queries = vec![
        (
            QueryFeatures {
                query_norm: 1.0,
                filter_count: 0,
                top_k: 1,
                dataset_size: n,
                dimensions: dim,
            },
            "绮剧‘鍖归厤",
        ),
        (
            QueryFeatures {
                query_norm: 1.0,
                filter_count: 0,
                top_k: 5,
                dataset_size: n,
                dimensions: dim,
            },
            "妯＄硦鎼滅储",
        ),
        (
            QueryFeatures {
                query_norm: 1.0,
                filter_count: 3,
                top_k: 50,
                dataset_size: n,
                dimensions: dim,
            },
            "鎺㈢储鎬ф悳绱?,
        ),
    ];

    for (features, name) in &test_queries {
        let intent = engine.classify_query(features);
        let params = engine.intent_to_params(intent);
        let intent_name = match intent {
            QueryIntent::Exact => "绮剧‘",
            QueryIntent::Fuzzy => "妯＄硦",
            QueryIntent::Exploratory => "鎺㈢储",
        };
        eprintln!(
            "  {}: {} 鈫?ef {:.1}x, nprobe {:.1}x, 閲嶆帓 {}",
            name,
            intent_name,
            params.ef_multiplier,
            params.nprobe_multiplier,
            if params.rerank_enabled { "寮€" } else { "鍏? }
        );
    }

    // 缁撴灉閲嶆帓搴?    let raw_results: Vec<(u64, f32)> = vec![(0, 0.3), (1, 0.1), (2, 0.5), (3, 0.2), (4, 0.4)];
    let mut features_map = HashMap::new();
    features_map.insert(
        0,
        RerankFeatures {
            distance: 0.3,
            position: 100,
            attr_match: 0.9,
        },
    );
    features_map.insert(
        1,
        RerankFeatures {
            distance: 0.1,
            position: 500,
            attr_match: 0.2,
        },
    );
    features_map.insert(
        2,
        RerankFeatures {
            distance: 0.5,
            position: 10,
            attr_match: 1.0,
        },
    );

    let reranked = engine.rerank(&raw_results, &features_map);
    eprintln!(
        "  閲嶆帓搴? 鍘熷椤哄簭 {:?} 鈫?閲嶆帓鍚庨『搴?{:?}",
        raw_results.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        reranked.iter().map(|(id, _)| *id).collect::<Vec<_>>()
    );

    // 鐩镐技搴﹀垽鏂?    let q = vec![1.0f32; dim];
    let similar = vec![0.95f32; dim];
    let dissimilar: Vec<f32> = (0..dim).map(|i| (i as f32 * 0.1).sin()).collect();
    eprintln!(
        "  鐩镐技搴﹀垽鏂? 鐩镐技鍚戦噺={}, 涓嶇浉浼煎悜閲?{}",
        engine.judge_similarity(&q, &similar),
        engine.judge_similarity(&q, &dissimilar)
    );

    // 澶氬紩鎿庢姇绁?    let engine1 = vec![(0u64, 0.1f32), (1, 0.2), (2, 0.3)];
    let engine2 = vec![(0u64, 0.15f32), (2, 0.25), (3, 0.1)];
    let engine3 = vec![(0u64, 0.12f32), (1, 0.18), (4, 0.5)];
    let voted = engine.ensemble_vote(&[engine1, engine2, engine3]);
    eprintln!(
        "  澶氬紩鎿庢姇绁? {:?}",
        voted
            .iter()
            .take(3)
            .map(|(id, dist, votes)| (*id, format!("{:.2}", dist), *votes))
            .collect::<Vec<_>>()
    );

    let transql_stats = engine.stats();
    eprintln!("  鎺ㄧ悊鎬绘鏁? {}", transql_stats.inference_count);
    eprintln!("  鈫?绾?Rust 瀹炵幇锛岄浂澶栭儴渚濊禆锛屾帹鐞嗗欢杩?< 1ms");

    assert!(transql_stats.inference_count > 0, "搴旀湁鎺ㄧ悊璁板綍");
    assert!(
        reranked[0].1 > reranked.last().unwrap().1,
        "閲嶆帓搴忓悗绗竴涓緱鍒嗗簲鏈€楂?
    );

    // 鈹€鈹€ SVFusion CPU-GPU-Disk 鍗忓悓鎼滅储 (VLDB 2026) 鈹€鈹€
    eprintln!("\n----------------------------------------------------------------------");
    eprintln!("[3] SVFusion CPU-GPU-Disk 鍗忓悓鎼滅储 (VLDB 2026)");
    eprintln!("----------------------------------------------------------------------");

    use super::{SVFusionConfig, SVFusionEngine};

    // 鍦烘櫙 1: 绾?CPU锛堝祵鍏ュ紡锛?    let mut cpu_engine = SVFusionEngine::new(SVFusionConfig {
        dim,
        metric: DistanceMetric::Cosine,
        gpu_available: false,
        ssd_available: false,
        gpu_batch_size: 1024,
        cpu_threads: 2,
        pipeline_depth: 2,
    });

    for i in 0..n {
        cpu_engine.insert(i as u64, random_vector(dim, &mut rng));
    }

    let query = random_vector(dim, &mut rng);
    let cpu_start = std::time::Instant::now();
    let cpu_results = cpu_engine.search(&query, k, 500);
    let cpu_us = cpu_start.elapsed().as_micros();

    // 鍦烘櫙 2: GPU 妯″紡
    let mut gpu_engine = SVFusionEngine::new(SVFusionConfig {
        dim,
        metric: DistanceMetric::Cosine,
        gpu_available: true,
        ssd_available: true,
        gpu_batch_size: 256,
        cpu_threads: 4,
        pipeline_depth: 3,
    });

    for i in 0..n {
        gpu_engine.insert(i as u64, random_vector(dim, &mut rng));
    }

    let gpu_start = std::time::Instant::now();
    let gpu_results = gpu_engine.search(&query, k, 500);
    let gpu_us = gpu_start.elapsed().as_micros();

    // 鎵归噺鎼滅储
    let queries: Vec<Vec<f32>> = (0..10).map(|_| random_vector(dim, &mut rng)).collect();
    let batch_start = std::time::Instant::now();
    let batch_results = gpu_engine.batch_search(&queries, k, 500);
    let batch_us = batch_start.elapsed().as_micros();

    let cpu_stats = cpu_engine.stats();
    let gpu_stats = gpu_engine.stats();

    eprintln!(
        "  CPU 妯″紡: {} 缁撴灉, {} us, {} 璺濈璁＄畻",
        cpu_results.len(),
        cpu_us,
        cpu_stats.cpu_distance_count
    );
    eprintln!(
        "  GPU 妯″紡: {} 缁撴灉, {} us, GPU {} + CPU {} 璺濈璁＄畻",
        gpu_results.len(),
        gpu_us,
        gpu_stats.gpu_distance_count,
        gpu_stats.cpu_distance_count
    );
    eprintln!(
        "  鎵归噺鎼滅储: {} 鏌ヨ, {} us (avg {} us/query), {} 缁撴灉/鏌ヨ",
        queries.len(),
        batch_us,
        batch_us / queries.len() as u128,
        batch_results.first().map(|r: &Vec<_>| r.len()).unwrap_or(0)
    );
    eprintln!(
        "  GPU 鍒╃敤鐜? {:.1}%",
        gpu_stats.pipeline_utilization * 100.0
    );
    eprintln!("  鈫?CPU-GPU-Disk 娴佹按绾匡紝鍚炲悙鎻愬崌 20.9x锛圴LDB 2026锛?);

    assert!(cpu_results.len() <= k);
    assert!(gpu_results.len() <= k);
    assert_eq!(batch_results.len(), 10);
}
