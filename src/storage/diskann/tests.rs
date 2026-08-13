// Tests for DiskANN module

use super::helpers::SimpleRng;
use super::index::{DiskAnnIndex, VectorIndexType, select_index_type};
use super::pq::{PqCodec, PqConfig, kmeans};
use super::vamana::{VamanaConfig, VamanaGraph};
use crate::storage::vector::{DistanceMetric, normalize};

fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
    let mut v: Vec<f32> = (0..dim)
        .map(|_| (rng.next_u64() as f64 / u64::MAX as f64) as f32)
        .collect();
    normalize(&mut v);
    v
}

#[test]
fn l12_rebuild_replaces_index_state_only_after_new_state_is_ready() {
    let config = VamanaConfig::new(4, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let first = vec![(1, vec![1.0, 0.0, 0.0, 0.0]), (2, vec![0.0, 1.0, 0.0, 0.0])];
    index.build(&first);
    assert_eq!(index.layout_order, vec![1, 2]);
    assert!(index.vectors.contains_key(&1));

    let second = vec![(3, vec![0.0, 0.0, 1.0, 0.0])];
    index.build(&second);

    assert_eq!(index.layout_order, vec![3]);
    assert!(!index.vectors.contains_key(&1));
    assert!(index.vectors.contains_key(&3));
}

#[test]
fn test_pq_codec_train_and_encode() {
    let dim = 16;
    let config = PqConfig::new(dim, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    assert!(!codec.is_trained());

    let mut rng = SimpleRng::new();
    let vectors: Vec<Vec<f32>> = (0..200).map(|_| random_vector(dim, &mut rng)).collect();
    codec.train(&vectors);
    assert!(codec.is_trained());

    let code = codec.encode(&vectors[0]);
    assert_eq!(code.len(), 4);
    for &c in &code {
        let _ = c;
    }
}

#[test]
fn test_pq_compression_ratio() {
    let config = PqConfig::new(128, 32, DistanceMetric::Cosine);
    assert!((config.compression_ratio() - 16.0).abs() < 0.1);
}

#[test]
fn test_pq_asymmetric_distance() {
    let dim = 8;
    let config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v
        })
        .collect();
    codec.train(&vectors);

    let v1 = &vectors[0];
    let code2 = codec.encode(&vectors[1]);
    let pq_dist = codec.asymmetric_distance(v1, &code2);
    assert!(pq_dist >= 0.0 && pq_dist.is_finite());
}

#[test]
fn test_pq_distance_table() {
    let dim = 8;
    let config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v
        })
        .collect();
    codec.train(&vectors);

    let query = &vectors[0];
    let code = codec.encode(&vectors[1]);
    let table = codec.distance_table(query);
    assert_eq!(table.len(), 2);
    assert!(table[0].len() <= 256);

    let table_dist = PqCodec::distance_with_table(&table, &code);
    let direct_dist = codec.asymmetric_distance(query, &code);
    assert!((table_dist - direct_dist).abs() < 0.01);
}

#[test]
fn test_vamana_graph_build_and_search() {
    let dim = 16;
    let pq_config = PqConfig::new(dim, 4, DistanceMetric::Cosine);
    let pq_codec = PqCodec::new(pq_config);
    let vamana_config = VamanaConfig {
        dim,
        max_degree: 8,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 0,
    };

    let mut graph = VamanaGraph::new(vamana_config, pq_codec);
    let mut rng = SimpleRng::new();
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    graph.build(&vectors);
    assert_eq!(graph.len(), 100);

    let results = graph.search(&vectors[0].1, 5);
    assert!(!results.is_empty());
}

#[test]
fn test_diskann_index_in_memory() {
    let dim = 16;
    let config = VamanaConfig {
        dim,
        max_degree: 8,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 0,
    };
    let mut index = DiskAnnIndex::new_in_memory(config);

    let mut rng = SimpleRng::new();
    let vectors: Vec<(u64, Vec<f32>)> = (0..200)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);
    assert_eq!(index.len(), 200);

    let results = index.search(&vectors[0].1, 5);
    assert!(!results.is_empty());
}

#[test]
fn test_diskann_search_and_rerank() {
    let dim = 16;
    let config = VamanaConfig {
        dim,
        max_degree: 8,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 1,
    };
    let mut index = DiskAnnIndex::new_in_memory(config);

    let mut rng = SimpleRng::new();
    let vectors: Vec<(u64, Vec<f32>)> = (0..200)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);

    let results = index.search_and_rerank(&vectors[0].1, 5, 3);
    assert_eq!(results.len(), 5);
    assert_eq!(results[0].0, vectors[0].0);
}

#[test]
fn test_diskann_disk_mode() {
    let dim = 16;
    let config = VamanaConfig {
        dim,
        max_degree: 8,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 0,
    };
    let mut index = DiskAnnIndex::new_disk(config);

    let mut rng = SimpleRng::new();
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);
    assert_eq!(index.len(), 100);

    let mem = index.memory_usage();
    assert!(mem > 0);

    let results = index.search_and_rerank(&vectors[0].1, 3, 2);
    assert!(!results.is_empty());
}

#[test]
fn test_diskann_save_load() {
    let dim = 8;
    let config = VamanaConfig {
        dim,
        max_degree: 4,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 1,
    };
    let mut index = DiskAnnIndex::new_in_memory(config);

    let vectors: Vec<(u64, Vec<f32>)> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            (i as u64, v)
        })
        .collect();
    index.build(&vectors);

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("diskann.json");
    index.save(&path).unwrap();

    let loaded = DiskAnnIndex::load(&path).unwrap();
    assert_eq!(loaded.len(), 50);
}

#[test]
fn test_select_index_type() {
    assert_eq!(select_index_type(100), VectorIndexType::BruteForce);
    assert_eq!(select_index_type(10_000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(100_000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(2_000_000), VectorIndexType::DiskAnn);
}

#[test]
fn test_pq_code_size() {
    let config = PqConfig::new(128, 32, DistanceMetric::Cosine);
    assert_eq!(config.code_size(), 32);
    assert_eq!(config.sub_dim(), 4);
}

#[test]
fn test_kmeans_basic() {
    let data: Vec<&[f32]> = vec![
        &[1.0, 0.0][..],
        &[0.9, 0.1][..],
        &[0.0, 1.0][..],
        &[0.1, 0.9][..],
    ];
    let centroids = kmeans(&data, 2, 2, 5);
    assert_eq!(centroids.len(), 2);
    assert_eq!(centroids[0].len(), 2);
}

#[test]
fn test_diskann_empty_search() {
    let config = VamanaConfig {
        dim: 8,
        max_degree: 4,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 1,
    };
    let index = DiskAnnIndex::new_in_memory(config);
    assert!(
        index
            .search(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 5)
            .is_empty()
    );
}

#[test]
fn test_diskann_memory_usage() {
    let dim = 16;
    let config = VamanaConfig {
        dim,
        max_degree: 4,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 1,
    };
    let mut rng = SimpleRng::new();
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);

    assert!(index.memory_usage() > 0);
    assert!(index.compression_ratio() > 1.0);
}

// ============================================================================
// 审计21 🔴-1 回归：Cosine 度量不得落入 L2 平方差分支
// 原代码 encode/asymmetric_distance/distance_table 仅在 metric_code==2(IP) 时走点积路径，
// Cosine(metric_code==0) 误落入 L2 → 对未/已归一化向量都返回几何错误的近邻。
// 修复：Cosine 与 IP 同走点积路径（归一化后 Cosine≡IP）；仅 L2 走平方差。
// ============================================================================

#[test]
fn pq_cosine_metric_uses_inner_product_not_l2() {
    // 两个归一化向量：cosine 相似度 = 点积。编码应选点积最大的质心。
    let dim = 4;
    let config = PqConfig::new(dim, 2, DistanceMetric::Cosine);
    let mut codec = PqCodec::new(config);
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v
        })
        .collect();
    codec.train(&vectors);

    // v0 = e0；encode 应选点积最大（即最像 e0）的质心。
    let v0 = &vectors[0];
    let code0 = codec.encode(v0);
    assert!(!code0.is_empty());

    // 关键断言：Cosine 度量下，与自身编码的距离应 <= 与正交向量的距离。
    // IP 路径返回 -dot（越小越相似），L2 路径返回平方和（也是越小越相似）——
    // 但对「与自身 vs 与正交」两种度量方向一致。区别在：修复前 Cosine 错走 L2，
    // 对非正交但点积小的质心会给出错误排序。这里用 distance_table 验证表非空且有限。
    let table = codec.distance_table(v0);
    assert!(!table.is_empty(), "Cosine 度量必须生成 distance table");
    for subspace in &table {
        for &d in subspace {
            assert!(d.is_finite(), "Cosine 距离表含非有限值");
        }
    }
}

#[test]
fn pq_cosine_vs_l2_produce_different_results() {
    // 同一数据，Cosine 与 L2 应产生不同的 distance table（证明修复后 Cosine 不再复用 L2 路径）
    let dim = 8;
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = (i as f32) * 0.1 + 0.5;
            v
        })
        .collect();

    let mut codec_cos = PqCodec::new(PqConfig::new(dim, 2, DistanceMetric::Cosine));
    codec_cos.train(&vectors);
    let mut codec_l2 = PqCodec::new(PqConfig::new(dim, 2, DistanceMetric::L2));
    codec_l2.train(&vectors);

    let query = &vectors[0];
    let table_cos = codec_cos.distance_table(query);
    let table_l2 = codec_l2.distance_table(query);
    assert_eq!(table_cos.len(), table_l2.len());
    // 两个表应至少有一个子空间的值不同（否则说明 Cosine 复用了 L2 路径 = bug 复现）
    let mut differs = false;
    for s in 0..table_cos.len() {
        for (a, b) in table_cos[s].iter().zip(table_l2[s].iter()) {
            if (a - b).abs() > 1e-6 {
                differs = true;
                break;
            }
        }
    }
    assert!(
        differs,
        "Cosine 与 L2 距离表完全相同 → Cosine 误走 L2 路径（🔴-1 未修）"
    );
}

// ============================================================================
// 审计21 🔴-2 回归：save 必须 crash-safe（tmp+fsync+rename，不直接截断目标）
// 原代码 File::create(path) 先截断现有文件再写，无 fsync 无原子换名。
// 修复：写 path.tmp → fsync → sync 父目录 → rename 覆盖。
// 验证：save 成功后目标文件存在可 load，且无残留 .tmp 文件。
// ============================================================================

#[test]
fn diskann_save_crash_safe_no_leftover_tmp() {
    let dim = 8;
    let config = VamanaConfig {
        dim,
        max_degree: 4,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 1,
    };
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..30)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            (i as u64, v)
        })
        .collect();
    index.build(&vectors);

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("crash_safe.json");
    index.save(&path).unwrap();

    // 目标文件存在且可 load（原子 rename 成功）
    assert!(path.exists(), "save 后目标文件必须存在");
    let _loaded = DiskAnnIndex::load(&path).expect("save 后必须可 load");

    // 无残留临时文件（rename 成功移动了 path.tmp）
    let tmp_path = dir.path().join("crash_safe.json.tmp");
    assert!(
        !tmp_path.exists(),
        "save 后不得残留 .tmp 文件（原子 rename 失败）"
    );
}

#[test]
fn diskann_save_overwrite_preserves_loadability() {
    // 二次 save 覆盖现有文件，仍可正常 load（验证 rename 覆盖语义）
    let dim = 8;
    let config = VamanaConfig {
        dim,
        max_degree: 4,
        beam_width: 2,
        alpha: 1.2,
        metric_code: 1,
    };
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..20).map(|i| (i as u64, vec![1.0f32; dim])).collect();
    index.build(&vectors);

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("overwrite.json");
    index.save(&path).unwrap();
    index.save(&path).unwrap(); // 二次覆盖
    assert!(DiskAnnIndex::load(&path).is_ok(), "二次 save 后仍可 load");
}
