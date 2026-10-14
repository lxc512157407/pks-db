//! SIFT1M 多引擎召回率测试（IVF-PQ / DiskANN-Vamana）——`sift1m_recall.rs`（HNSW）的姊妹篇。
//!
//! 背景（plan41-assets #14 原案「全引擎」的收尾）：SIFT1M 真值语料此前只接了
//! HNSW 一线，IVF-PQ 与 DiskANN 未接 recall 硬断言——两引擎的索引质量无
//! 外部 oracle 交叉验证。本文件补齐：同一 groundtruth（ivecs top-100），
//! 三引擎共用口径（recall@10、id=行号），与 ann-benchmarks / faiss 文献可比。
//!
//! 门控与 HNSW 版一致：语料目录不存在时跳过（不进常规 CI）；`SIFT1M_MAX_BASE`
//! 截小冒烟（真值过滤到截断域内口径）。
//!
//! 跑法（feature 门控同款）：
//! `cargo test -p pks-vector --features vector-search --lib test_sift1m -- --nocapture --test-threads=1`

use super::*;
use crate::storage::diskann::{DiskAnnIndex, VamanaConfig};
use std::collections::HashSet;
use std::path::PathBuf;

/// 语料目录探测（与 sift1m_recall.rs 同款：环境变量 > 私有语料仓默认路径）
fn sift1m_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("SIFT1M_DIR") {
        let p = PathBuf::from(dir);
        return if p.is_dir() { Some(p) } else { None };
    }
    let default = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../pks-corpus/external/ann-benchmarks/sift1m");
    if default.is_dir() {
        Some(default)
    } else {
        None
    }
}

/// 三引擎共用的真值召回统计：truth 过滤到截断域（id < base_n），空真值查询不计
fn recall_at_k(
    results: &[(u64, f32)],
    truth_row: &[i32],
    base_n: usize,
    k: usize,
    hits: &mut usize,
    total: &mut usize,
) {
    let res: HashSet<u64> = results.iter().map(|(id, _)| *id).collect();
    let truth: HashSet<u64> = truth_row
        .iter()
        .filter(|&&i| (i as usize) < base_n)
        .take(k)
        .map(|&i| i as u64)
        .collect();
    if truth.is_empty() {
        return;
    }
    *hits += res.intersection(&truth).count();
    *total += truth.len();
}

/// SIFT1M 真值召回率：IVF-PQ recall@10。
///
/// 断言门（faiss 文献口径 SIFT1M 1M×128，nlist=√N≈1024/nprobe=16/M=8
/// recall@10 约 0.6~0.9 区间，rerank 后可达 0.95+）：全量 > 0.60（rerank
/// 路径计入），冒烟（截断域真值口径）> 0.50。IVF-PQ 是有损压缩索引，
/// 门低于 HNSW（0.90）是索引形态差异不是质量回归。
#[test]
fn test_sift1m_ivfpq_recall() {
    let Some(dir) = sift1m_dir() else {
        eprintln!("[sift1m-ivfpq] 语料目录不存在，跳过");
        return;
    };
    let max_base: usize = std::env::var("SIFT1M_MAX_BASE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX);

    let t0 = std::time::Instant::now();
    let (base, dim) = crate::storage::vector::tests::sift1m_recall::read_fvecs_public(
        &dir.join("sift_base.fvecs"),
    )
    .expect("读 sift_base.fvecs");
    let (queries, qdim) = crate::storage::vector::tests::sift1m_recall::read_fvecs_public(
        &dir.join("sift_query.fvecs"),
    )
    .expect("读 sift_query.fvecs");
    let gt = crate::storage::vector::tests::sift1m_recall::read_ivecs_public(
        &dir.join("sift_groundtruth.ivecs"),
    )
    .expect("读 sift_groundtruth.ivecs");
    assert_eq!(dim, qdim, "base 与 query 维度不一致");

    let smoke = max_base < base.len();
    let base_n = base.len().min(max_base);
    let subset: Vec<Vec<f32>> = base.iter().take(base_n).cloned().collect();
    eprintln!(
        "[sift1m-ivfpq] 语料加载 {:.1}s：base 取 {base_n} 条（{}）dim={dim}，query {} 条",
        t0.elapsed().as_secs_f64(),
        if smoke { "冒烟截断" } else { "全量" },
        queries.len()
    );

    // nlist 随数据量缩放（√N 到 4√N 区间内取 √N；全量 1M → 1000）
    let nlist = (base_n as f64).sqrt() as usize;
    let mut index = IvfPqIndex::new(IvfPqConfig {
        nlist,
        nprobe: (nlist / 16).max(1),
        m: 8, // 128 % 8 == 0
        dim,
        metric: DistanceMetric::L2,
        kmeans_iters: 10,
    });
    let t_train = std::time::Instant::now();
    // 训练集抽样：全量 kmeans 太慢，10 万条已远超 nlist×39 的经验需求
    let train_stride = (base_n / 100_000).max(1);
    let training: Vec<Vec<f32>> = subset
        .iter()
        .step_by(train_stride)
        .cloned()
        .collect();
    index.train(&training);
    eprintln!(
        "[sift1m-ivfpq] 训练完成（nlist={nlist}, 样本 {}）用时 {:.1}s",
        training.len(),
        t_train.elapsed().as_secs_f64()
    );
    for (i, v) in subset.iter().enumerate() {
        index.insert(i as u64, v.clone());
    }
    eprintln!("[sift1m-ivfpq] 插入 {base_n} 条完成，用时 {:.1}s", t0.elapsed().as_secs_f64());

    let k = 10usize;
    let nq = queries.len().min(1000);
    let mut hits = 0usize;
    let mut total = 0usize;
    let t_search = std::time::Instant::now();
    for (qi, q) in queries.iter().take(nq).enumerate() {
        let res = index.search(q, k);
        recall_at_k(&res, &gt[qi], base_n, k, &mut hits, &mut total);
    }
    let recall = hits as f32 / total as f32;
    let qps = nq as f64 / t_search.elapsed().as_secs_f64();
    eprintln!(
        "\n=== SIFT1M IVF-PQ recall@{k}（L2, nlist={nlist}, M=8, rerank）==="
    );
    eprintln!("[sift1m-ivfpq] Recall@{k}: {:.2}%  QPS: {qps:.0}", recall * 100.0);

    let gate = if smoke { 0.50 } else { 0.60 };
    assert!(
        recall > gate,
        "SIFT1M IVF-PQ recall@{k} = {:.1}% 低于 {:.0}%（nlist={nlist}）",
        recall * 100.0,
        gate * 100.0
    );
}

/// SIFT1M 真值召回率：DiskANN（in-memory Vamana 图）recall@10。
///
/// **断言门校准（2026-10-09 三轮实测）**：
/// - 修复前（56-🟠-4，best 按 k 截断 + beam_width 死参数）：纯 PQ 49.7%（20k），
///   beam 50→400 逐位零敏感；rerank(20x) 86.7%。
/// - 修复后（L=max(beam,k) 队列）beam 敏感性恢复。20k 口径：
///   50→72.0% / 150→83.8% / 200→91.6% / 400→95.6%。
/// - **规模衰减实锤**（图连通性随 N 退化，DiskANN 本性，论文靠加 L 补偿）：
///   100k 同 L=300 比 20k 低 ~12 个点（20k@150=83.8% ↔ 100k@300=72.4%）；
///   100k 档实测 L=250→rerank 85.0% / 300→87.3% / 400→90.6%。
/// 据此默认 L=300，双门按规模分档：冒烟(<1M) rerank>0.75 / 纯 PQ>0.65；
/// 全量(1M) rerank>0.85（夜巡口径，~1h，常规验证靠 SIFT1M_MAX_BASE 截小）。
///
/// **56-🟢-6 杠杆终判补充（2026-10-09~14，详见 docs/audit/BATCH-56.md）**：
/// - 100k：两段式 alpha + R=96 → rerank 90.46%（现役最优口径）；
/// - L=600/池 40x/rounds=4 三重零变化 → 参数面饱和，贪心图达质量极限；
/// - M=64（码字分配）零变化 vs CENT=65536（总码长 16bit）100k 纯 PQ +14pt
///   → 精度变量是总码长非分配维度；TRAIN_SAMPLE=50k 降采样训练近似无损；
/// - **1M 终考：u16 纯 PQ 62.03→76.58（+14.6pt）但 rerank 80.37→80.22 持平
///   → 1M 缺口归因图覆盖（非码本精度），0.85 门未达属架构缺口，破局需
///   图结构改造（SSD 两级/增量精修/merge 图），已登记新战役**。
#[test]
fn test_sift1m_diskann_recall() {
    let Some(dir) = sift1m_dir() else {
        eprintln!("[sift1m-diskann] 语料目录不存在，跳过");
        return;
    };
    let max_base: usize = std::env::var("SIFT1M_MAX_BASE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX);

    let t0 = std::time::Instant::now();
    let (base, dim) = crate::storage::vector::tests::sift1m_recall::read_fvecs_public(
        &dir.join("sift_base.fvecs"),
    )
    .expect("读 sift_base.fvecs");
    let (queries, qdim) = crate::storage::vector::tests::sift1m_recall::read_fvecs_public(
        &dir.join("sift_query.fvecs"),
    )
    .expect("读 sift_query.fvecs");
    let gt = crate::storage::vector::tests::sift1m_recall::read_ivecs_public(
        &dir.join("sift_groundtruth.ivecs"),
    )
    .expect("读 sift_groundtruth.ivecs");
    assert_eq!(dim, qdim, "base 与 query 维度不一致");

    let smoke = max_base < base.len();
    let base_n = base.len().min(max_base);
    let vectors: Vec<(u64, Vec<f32>)> = base
        .iter()
        .take(base_n)
        .enumerate()
        .map(|(i, v)| (i as u64, v.clone()))
        .collect();
    eprintln!(
        "[sift1m-diskann] 语料加载 {:.1}s：base 取 {base_n} 条（{}）dim={dim}",
        t0.elapsed().as_secs_f64(),
        if smoke { "冒烟截断" } else { "全量" }
    );

    let mut index = DiskAnnIndex::new_in_memory(VamanaConfig::new(
        dim,
        std::env::var("SIFT1M_DISKANN_R")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(64), // R: 论文默认最大度（env 可调，56-🟢-6 实验②诊断口）
        std::env::var("SIFT1M_DISKANN_L")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300), // L: 搜索 beam（默认 300=100k 档校准值；env 可调诊断）
        1.2, // alpha
        DistanceMetric::L2,
    ));
    // 56-🟢-6 c 项诊断口：optimize_rounds 默认 2，SIFT1M_DISKANN_ROUNDS 可调
    //（论文口径迭代至收敛；VamanaGraph::optimize_neighbors 两段式 alpha 首轮
    // 1.0 后续 1.2，加轮=更多 1.2 pass 改善长程边）
    if let Some(rounds) = std::env::var("SIFT1M_DISKANN_ROUNDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        index.graph.config.optimize_rounds = Some(rounds);
    }
    // 56-🟢-8 图缓存（实验基建）：SIFT1M_DISKANN_GRAPH_CACHE=路径。存在则
    // 载入跳过 build（12722s 级只烧一次，搜索侧杠杆实验降到分钟级）；不存在
    // 则 build 后存出。缓存命中要求 R/REFINE 等 build 侧参数一致——header
    // 校验 M/CENT/节点数，配置漂移由调用方保证（同名缓存只配同参实验）。
    let cache_path = std::env::var("SIFT1M_DISKANN_GRAPH_CACHE").ok();
    let mut cache_hit = false;
    if let Some(cp) = &cache_path {
        if std::path::Path::new(cp).exists() {
            let t_load = std::time::Instant::now();
            match crate::storage::diskann::vamana::VamanaGraph::load_graph_cache(
                std::path::Path::new(cp),
                index.graph.config.clone(),
            ) {
                Ok(g) => {
                    index.graph = g;
                    cache_hit = true;
                    eprintln!(
                        "[sift1m-diskann] 图缓存命中 {}，载入 {:.1}s（跳过 build）",
                        cp,
                        t_load.elapsed().as_secs_f64()
                    );
                }
                Err(e) => eprintln!("[sift1m-diskann] 图缓存载入失败({e})，回退全量 build"),
            }
        }
    }
    let t_build = std::time::Instant::now();
    if !cache_hit {
        index.build(&vectors);
        if let Some(cp) = &cache_path {
            match index
                .graph
                .save_graph_cache(std::path::Path::new(cp))
            {
                Ok(()) => eprintln!("[sift1m-diskann] 图缓存已存出 {cp}"),
                Err(e) => eprintln!("[sift1m-diskann] 图缓存存出失败({e})"),
            }
        }
    } else {
        // 缓存命中跳过 build，但 rerank 依赖 index.vectors 全精度表——
        // 该表只在 build 里填充，此处补齐（只填表不走建图）
        index.vectors = vectors.iter().map(|(id, v)| (*id, v.clone())).collect();
    }
    // 56-🟢-9 层级入口层（SIFT1M_DISKANN_HIER=1）：码空间 k-means 簇 medoid
    // 构建（1M 档 C≈1000，构建 ~秒级），查询时粗定位最近 medoid 作入口
    // 56-🟢-10 上层图边（SIFT1M_DISKANN_HIER_EDGE=1）：medoid 间真建边
    //（SIFT1M_DISKANN_K_UPPER 默认 16），查询时上层贪心走路至近查询 medoid
    // 再起底层束——长程边落点，HNSW 上层同构
    if std::env::var("SIFT1M_DISKANN_HIER").as_deref() == Ok("1")
        || std::env::var("SIFT1M_DISKANN_HIER_EDGE").as_deref() == Ok("1")
    {
        let t_med = std::time::Instant::now();
        index.graph.build_cluster_medoids();
        eprintln!(
            "[sift1m-diskann] 层级 medoid 层构建完成 {} 个（{:.1}s）",
            index.graph.cluster_medoids.len(),
            t_med.elapsed().as_secs_f64()
        );
        if std::env::var("SIFT1M_DISKANN_HIER_EDGE").as_deref() == Ok("1") {
            let k_upper = std::env::var("SIFT1M_DISKANN_K_UPPER")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(16);
            let t_edge = std::time::Instant::now();
            index.graph.build_medoid_edges(k_upper);
            eprintln!(
                "[sift1m-diskann] 上层图边构建完成 K={}（{:.1}s）",
                k_upper,
                t_edge.elapsed().as_secs_f64()
            );
        }
    }
    eprintln!(
        "[sift1m-diskann] build 完成 {} 条，用时 {:.1}s（cache_hit={cache_hit}）",
        index.len(),
        t_build.elapsed().as_secs_f64()
    );

    let k = 10usize;
    let nq = queries.len().min(1000);
    // 纯 PQ 路径留档（现状基线，修复 56-🟠-4 后对照）
    let mut hits_pq = 0usize;
    let mut total_pq = 0usize;
    let t_pq = std::time::Instant::now();
    for (qi, q) in queries.iter().take(nq).enumerate() {
        let res = index.search(q, k);
        recall_at_k(&res, &gt[qi], base_n, k, &mut hits_pq, &mut total_pq);
    }
    let recall_pq = hits_pq as f32 / total_pq as f32;
    let qps_pq = nq as f64 / t_pq.elapsed().as_secs_f64();
    eprintln!(
        "[sift1m-diskann] 纯 PQ search recall@{k}: {:.2}%  QPS: {qps_pq:.0}",
        recall_pq * 100.0
    );

    // 断言口径：search_and_rerank（超采样默认 20x + 原始向量精确重排；
    // SIFT1M_DISKANN_OS 可调——56-🟢-6 第四域 a 项诊断口：L 饱和实验的
    // 池恒 20x=200，beam 600 挖到的深域候选未进池即弃）
    let over_sample = std::env::var("SIFT1M_DISKANN_OS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let mut hits = 0usize;
    let mut total = 0usize;
    let t_search = std::time::Instant::now();    for (qi, q) in queries.iter().take(nq).enumerate() {
        let res = index.search_and_rerank(q, k, over_sample);
        recall_at_k(&res, &gt[qi], base_n, k, &mut hits, &mut total);
    }
    let recall = hits as f32 / total as f32;
    let qps = nq as f64 / t_search.elapsed().as_secs_f64();
    eprintln!(
        "\n=== SIFT1M DiskANN(Vamana, in-memory) recall@{k}（L2, R=64, rerank {over_sample}x）==="
    );
    eprintln!("[sift1m-diskann] Recall@{k}: {:.2}%  QPS: {qps:.0}", recall * 100.0);

    // 规模分档门：冒烟（截断域真值口径）与全量 1M（夜巡口径）分开校准——
    // 图连通性随 N 退化，单一门要么放走全量回归要么误杀冒烟
    let (gate_rerank, gate_pq) = if smoke { (0.75, 0.65) } else { (0.85, 0.70) };
    assert!(
        recall > gate_rerank,
        "SIFT1M DiskANN recall@{k} = {:.1}% 低于 {:.0}%（rerank 口径）",
        recall * 100.0,
        gate_rerank * 100.0
    );
    // L 队列回归门：56-🟠-4 修复前纯 PQ 路径 49.7% 且对 beam 无敏感——
    // 跌破 gate_pq 即搜索深度修复被回退/劣化
    assert!(
        recall_pq > gate_pq,
        "SIFT1M DiskANN 纯 PQ recall@{k} = {:.1}% 低于 {:.0}%——L 队列修复（56-🟠-4）疑似回退",
        recall_pq * 100.0,
        gate_pq * 100.0
    );
}
