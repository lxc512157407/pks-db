//! SIFT1M 标准基准语料召回率测试（texmex IRISA 语料，L2 口径）
//!
//! 语料：`F:\datachain\pks-corpus\external\ann-benchmarks\sift1m\`（私有语料仓，
//! 下载源 ftp://ftp.irisa.fr/local/texmex/corpus/sift.tar.gz，161MB 解压 516MB+）。
//! 与 `recall_eval.rs`（随机向量，功能回归兜底）互补：本测试用**真实图像特征分布**
//! （簇聚集 + 长尾）测索引质量，数字可与 ann-benchmarks / faiss / pgvector 论文口径对齐。
//!
//! fvecs 格式：每条记录 `[dim:i32 LE][dim 个 f32 LE]` 连续排列；
//! ivecs 格式：每条记录 `[n:i32 LE][n 个 i32 LE]`，groundtruth 为 1 万查询 × top-100 真值。
//!
//! 门控：语料目录不存在时跳过（不进常规 CI）；`SIFT1M_MAX_BASE` 可截小做快速冒烟。
//! 跑法（注意 feature 门控，漏 `--features vector-search` 会 0 命中）：
//! `cargo test -p pks-vector --features vector-search --lib test_sift1m -- --nocapture --test-threads=1`

use super::*;
use std::collections::HashSet;
use std::path::PathBuf;

/// 语料目录探测：环境变量 > 私有语料仓默认路径
pub(crate) fn sift1m_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("SIFT1M_DIR") {
        let p = PathBuf::from(dir);
        return if p.is_dir() { Some(p) } else { None };
    }
    // 相对 pks-vector crate 上溯：F:/datachain/pks-db/crates/pks-vector → pks-corpus
    let default = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../pks-corpus/external/ann-benchmarks/sift1m");
    if default.is_dir() {
        Some(default)
    } else {
        None
    }
}

/// 读 fvecs：返回 (向量列表, 维度)。每条记录 [dim:i32][dim×f32]。
/// pub(crate)：sift1m_multi_engine（IVF-PQ/DiskANN 姊妹篇）复用同一 loader。
pub(crate) fn read_fvecs_public(path: &std::path::Path) -> std::io::Result<(Vec<Vec<f32>>, usize)> {
    read_fvecs(path)
}
fn read_fvecs(path: &std::path::Path) -> std::io::Result<(Vec<Vec<f32>>, usize)> {
    let bytes = std::fs::read(path)?;
    let mut vectors = Vec::new();
    let mut dim: usize = 0;
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let d = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        off += 4;
        debug_assert!(d > 0, "fvecs 维度头非法: {d}");
        if dim == 0 {
            dim = d as usize;
        }
        let vec_len = (d as usize) * 4;
        assert!(
            off + vec_len <= bytes.len(),
            "fvecs 截断：{} 剩余 {} 字节",
            path.display(),
            bytes.len() - off
        );
        let floats: Vec<f32> = bytes[off..off + vec_len]
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        off += vec_len;
        vectors.push(floats);
    }
    assert!(dim > 0, "fvecs 空：{}", path.display());
    Ok((vectors, dim))
}

/// 读 ivecs：返回每条变长 i32 列表。groundtruth 为 [n:i32][n×i32]。
/// pub(crate)：sift1m_multi_engine 复用同一 loader。
pub(crate) fn read_ivecs_public(path: &std::path::Path) -> std::io::Result<Vec<Vec<i32>>> {
    read_ivecs(path)
}
fn read_ivecs(path: &std::path::Path) -> std::io::Result<Vec<Vec<i32>>> {
    let bytes = std::fs::read(path)?;
    let mut rows = Vec::new();
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let n = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        assert!(off + n * 4 <= bytes.len(), "ivecs 截断：{}", path.display());
        let row: Vec<i32> = bytes[off..off + n * 4]
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        off += n * 4;
        rows.push(row);
    }
    Ok(rows)
}

/// L2 口径 HNSW 配置（SIFT 标准基准参数，对标 ann-benchmarks 默认 M=16）
fn l2_config(dim: usize, ef_c: usize, ef_s: usize) -> HnswConfig {
    HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: ef_c,
        ef_search: ef_s,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
        search_patience: 5,
    }
}

/// SIFT1M 真值召回率：HNSW recall@10（真实数据分布）
#[test]
fn test_sift1m_hnsw_recall() {
    let Some(dir) = sift1m_dir() else {
        eprintln!("[sift1m] 语料目录不存在，跳过（拉取见 ftp://ftp.irisa.fr/local/texmex/corpus/sift.tar.gz）");
        return;
    };
    let max_base: usize = std::env::var("SIFT1M_MAX_BASE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX);

    let t0 = std::time::Instant::now();
    let (base, dim) = read_fvecs(&dir.join("sift_base.fvecs")).expect("读 sift_base.fvecs");
    let (queries, qdim) = read_fvecs(&dir.join("sift_query.fvecs")).expect("读 sift_query.fvecs");
    let gt = read_ivecs(&dir.join("sift_groundtruth.ivecs")).expect("读 sift_groundtruth.ivecs");
    assert_eq!(dim, qdim, "base 与 query 维度不一致");
    eprintln!(
        "[sift1m] 语料加载 {:.1}s：base {} 条 dim={}，query {} 条，gt {} 条",
        t0.elapsed().as_secs_f64(),
        base.len(),
        dim,
        queries.len(),
        gt.len()
    );

    // 截小冒烟：base 截断后真值仍按全量口径对齐（真值 id >= max_base 的算 miss，
    // 所以冒烟模式只看相对值，断言门放宽）
    let smoke = max_base < base.len();
    let base_n = base.len().min(max_base);

    // 建索引（id = 向量在 base 中的行号，与 groundtruth 的 id 同口径）
    let mut index = HnswIndex::new(l2_config(dim, 200, 100));
    for (i, v) in base.iter().take(base_n).enumerate() {
        index.insert(i as u64, v.clone());
    }
    eprintln!(
        "[sift1m] 索引构建完成：{} 条，用时 {:.1}s",
        index.len(),
        t0.elapsed().as_secs_f64()
    );

    let k = 10usize;
    let nq = queries.len().min(1000); // 1000 查询足够稳定，1 万全量留给 bench
    let mut hits = 0usize;
    let mut total = 0usize;
    let t_search = std::time::Instant::now();
    for (qi, q) in queries.iter().take(nq).enumerate() {
        let res: HashSet<u64> = index.search(q, k).iter().map(|(id, _)| *id).collect();
        // 截断冒烟：真值过滤到索引域内（id < base_n），否则全量真值里 ~90%
        // 落在截断域外，把召回率上限压到 ~10%，测的不是索引质量
        let truth: HashSet<u64> = gt[qi]
            .iter()
            .filter(|&&i| (i as usize) < base_n)
            .take(k)
            .map(|&i| i as u64)
            .collect();
        if truth.is_empty() {
            continue; // 该查询真值全被截掉，不计入
        }
        hits += res.intersection(&truth).count();
        total += truth.len();
    }
    let recall = hits as f32 / total as f32;
    let qps = nq as f64 / t_search.elapsed().as_secs_f64();
    eprintln!(
        "\n=== SIFT1M HNSW recall@{k}（L2, M=16, efC=200, efS=100, Ada-ef 自适应）===",
    );
    eprintln!("[sift1m] base={base_n}（{}）, 查询 {nq} 条", if smoke { "冒烟截断" } else { "全量" });
    eprintln!("[sift1m] Recall@{k}: {:.2}%", recall * 100.0);
    eprintln!("[sift1m] QPS: {qps:.0}");

    // 断言门：smoke 模式已过滤真值到截断域内，测的是索引质量本身（不受真值截断限制），
    // 期望比全量模式略低但应 >80%（SIFT 簇结构比随机好，索引应能找到大部分截断域内真值）。
    // 全量模式 HNSW(efS=100) 对 SIFT1M 应轻松 >90%（文献口径 M=16/efC=200 达 ~98%+）。
    if smoke {
        assert!(
            recall > 0.80,
            "SIFT1M 冒烟 recall@{k} = {:.1}% 低于 80%（截断域内真值口径）",
            recall * 100.0
        );
    } else {
        assert!(
            recall > 0.90,
            "SIFT1M 全量 recall@{k} = {:.1}% 低于 90%，索引质量回归",
            recall * 100.0
        );
    }
}
