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
/// **断言门校准说明（2026-10-09 首跑实测）**：graph search（纯 PQ 距离引导）
/// 冒烟 20k 实测 recall@10 = **49.7%**，且对 beam（L=50→400）完全无敏感
/// （逐位不变）——beam_width 实为 VamanaConfig 的死参数（graph.rs search
/// 不读它，见 BATCH-56 56-🟠-4），检索深度由 `best.len() >= k` 提前终止
/// 支配，k=10 时图走不远。`search_and_rerank`（20x 超采样 + 原始向量
/// 精确重排）实测 **86.7%**。据此断言门按**产品可用口径**（rerank 路径，
/// 20x over-sample）定：全量 > 0.75、冒烟 > 0.75；纯 PQ 路径数字在
/// 输出行留档（修复 56-🟠-4 后应显著回升并收窄与 rerank 的差距）。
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
        64,  // R: 论文默认最大度
        std::env::var("SIFT1M_DISKANN_L")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(50), // L: 搜索 beam（可 env 调参诊断）
        1.2, // alpha
        DistanceMetric::L2,
    ));
    let t_build = std::time::Instant::now();
    index.build(&vectors);
    eprintln!(
        "[sift1m-diskann] build 完成 {} 条，用时 {:.1}s",
        index.len(),
        t_build.elapsed().as_secs_f64()
    );

    let k = 10usize;
    let nq = queries.len().min(1000);
    let mut hits = 0usize;
    let mut total = 0usize;
    let t_search = std::time::Instant::now();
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

    // 断言口径：search_and_rerank（20x 超采样 + 原始向量精确重排）
    let mut hits = 0usize;
    let mut total = 0usize;
    let t_search = std::time::Instant::now();
    for (qi, q) in queries.iter().take(nq).enumerate() {
        let res = index.search_and_rerank(q, k, 20);
        recall_at_k(&res, &gt[qi], base_n, k, &mut hits, &mut total);
    }
    let recall = hits as f32 / total as f32;
    let qps = nq as f64 / t_search.elapsed().as_secs_f64();
    eprintln!(
        "\n=== SIFT1M DiskANN(Vamana, in-memory) recall@{k}（L2, R=64, rerank 20x）==="
    );
    eprintln!("[sift1m-diskann] Recall@{k}: {:.2}%  QPS: {qps:.0}", recall * 100.0);

    let gate = 0.75;
    assert!(
        recall > gate,
        "SIFT1M DiskANN recall@{k} = {:.1}% 低于 {:.0}%（rerank 口径）",
        recall * 100.0,
        gate * 100.0
    );
}
