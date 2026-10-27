//! WHERE-KNN 延迟解剖基准（5 臂）——重建版
//!
//! 背景：原 bench 因 F: 满盘写入截断丢失，依据 prior 分析（五臂结构）重建。
//! 目的：量化 PKS「WHERE-KNN / ANN+结构化过滤」各阶段延迟与 DABS 遍历规模，
//!      为「PKS 比 PG 慢 1.4×」的语义错配结论提供逐臂实证。
//!
//! 五臂：
//!   臂1 距离内核计时（裸 distance 调用，基线）
//!   臂2 ef 扫描：search_with_ef(q,k,ef) for ef∈{50,100,200,800}（延迟/召回随 ef）
//!   臂3 Ada-ef 税：search()（Ada-ef 动态）vs search_with_ef(q,k,100)（固定 ef）
//!   臂4 DABS 图内过滤：search_dabs_filtered + AtomicUsize 计 filter 调用 = 遍历规模
//!   臂5 PG 同语义 post-filter：search_with_ef(q,k*10,200) + Rust 侧过滤
//!
//! 诚信声明：
//! - 测的是 PKS 原生引擎层（in-process），含 HNSW 构建/搜索全部路径；
//!   PG 侧经本地 TCP 测量，税差在配套文档中显式标注。
//! - 向量为随机单位向量（余弦度量）；clustered=500 簇、uniform=整体均匀。
//! - 过滤选择性 = id%10（10%），与 PG `WHERE category=?` 选择性等价，但走内存谓词。
//!
//! 运行：`cargo test -p pks-vector --features vector-search --lib -- --ignored bench_knn_anatomy`
//! 注意：HNSW 构建深递归，跑在 64MB 栈线程（Windows 默认 2MB 栈会栈溢出 abort）。

use super::*;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const DIM: usize = 128;
const N: usize = 20_000;
const K: usize = 10;
const NQ: usize = 500;
const SEL_MOD: usize = 10; // id % 10 == cat -> 10% 选择性
const RESULT_PATH: &str = "D:/pks_knn_anatomy_result.txt";

fn log(line: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(RESULT_PATH) {
        let _ = writeln!(f, "{}", line);
        let _ = f.flush();
    }
    eprintln!("{}", line);
}

#[derive(Clone, Copy)]
enum Dist {
    Uniform,
    Clustered,
}

fn build_index(dist: Dist) -> (HnswIndex, Vec<(u64, Vec<f32>)>, Vec<(Vec<f32>, usize)>) {
    // 默认参数：m=16 / ef_construction=200 / ef_search=100（与 prior 解剖一致）
    let cfg = cosine_config(DIM, 200, 100);
    let mut index = HnswIndex::new(cfg);
    let mut rng = SimpleRng::new();
    let mut stored = Vec::with_capacity(N);
    match dist {
        Dist::Uniform => {
            for i in 0..N as u64 {
                let v = random_vector(DIM, &mut rng);
                index.insert(i, v.clone());
                stored.push((i, v));
            }
        }
        Dist::Clustered => {
            // 500 簇，每簇 ~40 点，簇内加小噪声
            let n_clusters = 500usize;
            let per = N / n_clusters;
            let mut centers = Vec::with_capacity(n_clusters);
            for _ in 0..n_clusters {
                centers.push(random_vector(DIM, &mut rng));
            }
            let mut id = 0u64;
            for c in 0..n_clusters {
                let center = &centers[c];
                for _ in 0..per {
                    let mut v = vec![0f32; DIM];
                    for d in 0..DIM {
                        let noise = (rng.next_f64() as f32 - 0.5) * 0.2f32;
                        v[d] = center[d] + noise;
                    }
                    normalize(&mut v);
                    index.insert(id, v.clone());
                    stored.push((id, v));
                    id += 1;
                }
            }
        }
    }
    let mut queries = Vec::with_capacity(NQ);
    for _ in 0..NQ {
        let q = random_vector(DIM, &mut rng);
        let cat = (rng.next_u64() as usize) % SEL_MOD;
        queries.push((q, cat));
    }
    (index, stored, queries)
}

fn recall_of(result: &[(u64, f32)], gt: &[(u64, f32)]) -> f32 {
    let gt_set: HashSet<u64> = gt.iter().map(|(id, _)| *id).collect();
    let hit = result.iter().filter(|(id, _)| gt_set.contains(id)).count();
    hit as f32 / K as f32
}

/// 与已算好的「过滤 GT」HashSet 比对召回（臂4/臂5 的过滤查询用）
fn recall_of_set(result: &[(u64, f32)], gt_set: &HashSet<u64>) -> f32 {
    let hit = result.iter().filter(|(id, _)| gt_set.contains(id)).count();
    hit as f32 / K as f32
}

fn run_anatomy(dist: Dist) {
    let tag = match dist {
        Dist::Uniform => "UNIFORM",
        Dist::Clustered => "CLUSTERED",
    };
    log(&format!(
        "\n====== KNN 延迟解剖 [{tag}] (DIM={DIM}, N={N}, K={K}, NQ={NQ}, sel={}%) ======",
        SEL_MOD
    ));

    let (index, stored, queries) = build_index(dist);

    // 预计算暴力 GT（每查询）
    let mut gts = Vec::with_capacity(NQ);
    for (q, _) in &queries {
        gts.push(brute_force_top_k(q, &stored, K, DistanceMetric::Cosine));
    }
    // 预计算「过滤 GT」：仅在通过过滤(id%SEL_MOD==cat)的向量中取余弦 top-K。
    // 臂4/臂5 是过滤查询，必须与过滤 GT 比召回，否则会把「过滤结果」误比「未过滤 GT」。
    let mut fgts = Vec::with_capacity(NQ);
    for (q, cat) in &queries {
        let c = *cat;
        let mut scored: Vec<(u64, f32)> = stored
            .iter()
            .filter(|(id, _)| (*id as usize) % SEL_MOD == c)
            .map(|(id, v)| (*id, distance(q, v, DistanceMetric::Cosine)))
            .collect();
        scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(K);
        let set: HashSet<u64> = scored.iter().map(|(id, _)| *id).collect();
        fgts.push(set);
    }

    // 臂1：距离内核（裸 distance 调用）
    {
        let mut rng = SimpleRng::new();
        let q = random_vector(DIM, &mut rng);
        for _ in 0..2000 {
            let v = random_vector(DIM, &mut rng);
            let _ = distance(&q, &v, DistanceMetric::Cosine);
        }
        let iters = 100_000usize;
        let s = Instant::now();
        for _ in 0..iters {
            let v = random_vector(DIM, &mut rng);
            let _ = distance(&q, &v, DistanceMetric::Cosine);
        }
        let ns = s.elapsed().as_nanos() as f64 / iters as f64;
        log(&format!("[{tag}] 臂1 距离内核: {ns:>8.2} ns/次  (x{iters})"));
    }

    // 臂2：ef 扫描（单索引，search_with_ef）
    for &ef in &[50usize, 100, 200, 800] {
        let mut us = Vec::with_capacity(NQ);
        let mut rec = Vec::with_capacity(NQ);
        for qi in 0..NQ {
            let (q, _) = &queries[qi];
            let s = Instant::now();
            let r = index.search_with_ef(q, K, ef);
            us.push(s.elapsed().as_micros() as u64);
            rec.push(recall_of(&r, &gts[qi]));
        }
        let avg = us.iter().sum::<u64>() as f64 / NQ as f64;
        let avg_rec = rec.iter().sum::<f32>() as f64 / NQ as f64;
        log(&format!(
            "[{tag}] 臂2 ef={:<4} avg={:>9.1}us  recall={avg_rec:.3}",
            ef, avg
        ));
    }

    // 臂3：Ada-ef 税（search 动态 vs 固定 ef100）
    {
        let mut us_ada = Vec::with_capacity(NQ);
        let mut us_fix = Vec::with_capacity(NQ);
        let mut rec_ada = Vec::with_capacity(NQ);
        for qi in 0..NQ {
            let (q, _) = &queries[qi];
            let s = Instant::now();
            let r_ada = index.search(q, K);
            us_ada.push(s.elapsed().as_micros() as u64);
            let s = Instant::now();
            let _r_fix = index.search_with_ef(q, K, 100);
            us_fix.push(s.elapsed().as_micros() as u64);
            rec_ada.push(recall_of(&r_ada, &gts[qi]));
        }
        let avg_ada = us_ada.iter().sum::<u64>() as f64 / NQ as f64;
        let avg_fix = us_fix.iter().sum::<u64>() as f64 / NQ as f64;
        let avg_rec = rec_ada.iter().sum::<f32>() as f64 / NQ as f64;
        log(&format!(
            "[{tag}] 臂3 Ada-ef(search) avg={avg_ada:>9.1}us  vs 固定ef100 avg={avg_fix:>9.1}us  recall(ada)={avg_rec:.3}  (税={:+.1}us)",
            avg_ada - avg_fix
        ));
    }

    // 臂4：DABS 图内过滤 + 遍历规模（filter 调用计数）
    {
        // 预热 20 查询（稳定内部状态），不计计时
        for (q, cat) in queries.iter().take(20) {
            let c = *cat;
            let _ = index.search_dabs_filtered(q, K, |id| (id as usize) % SEL_MOD == c);
        }
        let filter_calls = AtomicUsize::new(0);
        let mut us = Vec::with_capacity(NQ);
        let mut rec = Vec::with_capacity(NQ);
        let mut calls = Vec::with_capacity(NQ);
        for qi in 0..NQ {
            let (q, cat) = &queries[qi];
            let c = *cat;
            let s = Instant::now();
            let r = index.search_dabs_filtered(q, K, |id| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                (id as usize) % SEL_MOD == c
            });
            us.push(s.elapsed().as_micros() as u64);
            rec.push(recall_of_set(&r, &fgts[qi]));
            calls.push(filter_calls.swap(0, Ordering::Relaxed));
        }
        let avg = us.iter().sum::<u64>() as f64 / NQ as f64;
        let avg_rec = rec.iter().sum::<f32>() as f64 / NQ as f64;
        let avg_calls = calls.iter().sum::<usize>() as f64 / NQ as f64;
        let max_calls = *calls.iter().max().unwrap_or(&0);
        log(&format!(
            "[{tag}] 臂4 DABS   avg={avg:>9.1}us  recall={avg_rec:.3}  遍历规模 avg={avg_calls:>8.1}节点/查询 (max={max_calls}, N={N}, 占比{:.1}%)",
            avg_calls / N as f64 * 100.0
        ));
    }

    // 臂5：PG 同语义 post-filter（固定 ef200 + 过扫描 10×，Rust 侧过滤）
    {
        let expansion = 10usize;
        let ef = 200usize;
        let mut us = Vec::with_capacity(NQ);
        let mut rec = Vec::with_capacity(NQ);
        for qi in 0..NQ {
            let (q, cat) = &queries[qi];
            let c = *cat;
            let s = Instant::now();
            let raw = index.search_with_ef(q, K * expansion, ef);
            let r: Vec<(u64, f32)> = raw
                .into_iter()
                .filter(|(id, _)| (*id as usize) % SEL_MOD == c)
                .take(K)
                .collect();
            us.push(s.elapsed().as_micros() as u64);
            rec.push(recall_of_set(&r, &fgts[qi]));
        }
        let avg = us.iter().sum::<u64>() as f64 / NQ as f64;
        let avg_rec = rec.iter().sum::<f32>() as f64 / NQ as f64;
        log(&format!(
            "[{tag}] 臂5 PG-postfilter(ef200,x{expansion}) avg={avg:>9.1}us  recall={avg_rec:.3}"
        ));
    }

    log(&format!("[{tag}] 完成"));
}

#[test]
#[ignore = "性能基准：cargo test -p pks-vector --features vector-search --lib -- --ignored bench_knn_anatomy"]
fn bench_knn_anatomy() {
    let _ = std::fs::write(RESULT_PATH, "");
    let handle = std::thread::Builder::new()
        .name("anatomy-worker".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            run_anatomy(Dist::Uniform);
            run_anatomy(Dist::Clustered);
        })
        .expect("spawn anatomy worker");
    handle.join().expect("anatomy worker panicked");
}
