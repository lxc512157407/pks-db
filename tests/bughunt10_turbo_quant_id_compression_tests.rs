//! ROUND-BugHunt-10：TurboQuant + ID 压缩 + IVF-PQ 边界/异常 bug 猎杀
//!
//! 认领模块：
//! - src/storage/vector/turbo_quant/quantizer.rs（TurboQuantizer）
//! - src/storage/vector/id_compression/compressor.rs（CompressedIdList）
//! - src/storage/vector/id_compression/ans.rs（CompressedInvertedList）
//! - src/storage/vector/ivf_pq/train.rs（IvfPqIndex::train）

use pks_db::storage::vector::DistanceMetric;
use pks_db::storage::vector::IvfPqConfig;
use pks_db::storage::vector::IvfPqIndex;
use pks_db::storage::vector::id_compression::{
    CompressedIdList, CompressedInvertedList, CompressedNeighborList,
};
use pks_db::storage::vector::turbo_quant::TurboQuantizer;

// ──────────────────────────────────────────────
// 1. TurboQuantizer 边界测试
// ──────────────────────────────────────────────

#[test]
fn quantize_dequantize_roundtrip_approximate() {
    let tq = TurboQuantizer::new(16);
    let v = (0..16).map(|i| i as f32).collect::<Vec<_>>();
    let (codes, norm) = tq.quantize(&v);
    assert_eq!(codes.len(), 16, "【边界】量化码数量应等于维度");
    assert!(norm > 0.0, "【边界】非零向量范数应大于 0");
    let restored = tq.dequantize(&codes, norm);
    assert_eq!(restored.len(), 16, "【边界】重建向量维度应等于原始维度");
}

#[test]
fn quantize_zero_vector_returns_zero() {
    let tq = TurboQuantizer::new(8);
    let (codes, norm) = tq.quantize(&[0.0f32; 8]);
    assert_eq!(norm, 0.0, "【边界】零向量范数应为 0");
    assert!(
        codes.iter().all(|&c| c == 0),
        "【边界】零向量量化码应全为 0"
    );
    let restored = tq.dequantize(&codes, norm);
    assert!(
        restored.iter().all(|&x| x == 0.0),
        "【边界】零向量重建后应全为 0"
    );
}

#[test]
fn quantize_nan_vector_no_panic() {
    let tq = TurboQuantizer::new(4);
    let v = vec![f32::NAN; 4];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tq.quantize(&v)));
    assert!(result.is_ok(), "【异常】NaN 向量不应 panic");
}

#[test]
fn quantize_inf_vector_no_panic() {
    let tq = TurboQuantizer::new(4);
    let v = vec![f32::INFINITY; 4];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tq.quantize(&v)));
    assert!(result.is_ok(), "【异常】Inf 向量不应 panic");
}

#[test]
fn dequantize_oob_code_no_panic() {
    // BugHunt-10 BUG-1: dequantize 对越界码值 panic（codebook 仅 8 元素，3-bit）
    // 修复后：越界码值返回 0.0 而非 panic
    let tq = TurboQuantizer::new(8);
    let codes = vec![8u8, 9u8, 255u8, 0u8, 1u8];
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tq.dequantize(&codes, 1.0)));
    assert!(result.is_ok(), "【异常】越界码值不应 panic");
}

#[test]
fn asymmetric_distance_oob_code_returns_max() {
    let tq = TurboQuantizer::new(8);
    let query = (0..8).map(|i| i as f32).collect::<Vec<_>>();
    let codes = vec![8u8; 8];
    let dist = tq.asymmetric_distance(&query, &codes, 1.0);
    assert!(
        dist >= f32::MAX * 0.999,
        "【异常】全越界码值应返回 f32::MAX"
    );
}

#[test]
fn asymmetric_distance_dim_mismatch_returns_max() {
    let tq = TurboQuantizer::new(8);
    let query = vec![0.0f32; 4];
    let codes = vec![0u8; 8];
    let dist = tq.asymmetric_distance(&query, &codes, 1.0);
    assert!(
        dist >= f32::MAX * 0.999,
        "【异常】维度不匹配应返回 f32::MAX"
    );
}

#[test]
fn new_dim_zero_no_panic() {
    let tq = TurboQuantizer::new(0);
    let (codes, norm) = tq.quantize(&[]);
    assert_eq!(codes.len(), 0);
    assert_eq!(norm, 0.0);
    let restored = tq.dequantize(&codes, norm);
    assert_eq!(restored.len(), 0);
}

#[test]
fn compression_ratio_dim_zero_no_panic() {
    let tq = TurboQuantizer::new(0);
    let ratio = tq.compression_ratio();
    assert!(!ratio.is_nan(), "【边界】dim=0 时压缩率不应为 NaN");
}

// ──────────────────────────────────────────────
// 2. CompressedIdList 边界测试
// ──────────────────────────────────────────────

#[test]
fn compress_decompress_roundtrip_normal() {
    let ids = vec![100u64, 200, 300, 150, 250];
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    let mut sorted: Vec<u64> = ids.clone();
    sorted.sort_unstable();
    assert_eq!(
        decompressed, sorted,
        "【功能】往返压缩应保留所有 ID（排序后）"
    );
}

#[test]
fn compress_decompress_single_element() {
    let compressed = CompressedIdList::compress(&[42u64]);
    let decompressed = compressed.decompress();
    assert_eq!(decompressed, vec![42u64]);
}

#[test]
fn compress_decompress_all_same() {
    let ids = vec![7u64; 100];
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    assert_eq!(decompressed, vec![7u64; 100]);
}

#[test]
fn compress_decompress_large_ids() {
    let ids = vec![u64::MAX, u64::MAX - 1, 0, 1];
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    let mut sorted: Vec<u64> = ids.clone();
    sorted.sort_unstable();
    assert_eq!(decompressed, sorted);
}

#[test]
fn get_out_of_bounds_returns_zero() {
    let compressed = CompressedIdList::compress(&[10, 20, 30]);
    assert_eq!(compressed.get(100), None, "【边界】越界 get 应返回 None");
    assert_eq!(
        compressed.get(3),
        None,
        "【边界】恰好等于 len 的 get 应返回 None"
    );
}

#[test]
fn get_range_start_ge_end_returns_empty() {
    let compressed = CompressedIdList::compress(&[10, 20, 30]);
    assert!(
        compressed.get_range(2, 2).is_empty(),
        "【边界】start=end 应返回空"
    );
    assert!(
        compressed.get_range(3, 1).is_empty(),
        "【边界】start>end 应返回空"
    );
}

#[test]
fn get_range_full_range_matches_decompress() {
    // BugHunt-10 BUG-2: get_range 存在 off-by-one，结果偏移一位
    // 修复后：get_range(0, len) 应与 decompress() 完全一致
    let ids: Vec<u64> = (0..100).map(|i| (i * 73 + 17) % 1000).collect();
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    let range = compressed.get_range(0, compressed.len());
    assert_eq!(
        range, decompressed,
        "【边界】get_range(0, len) 应等于 decompress()"
    );
}

#[test]
fn get_range_partial_matches_decompress_slice() {
    let ids: Vec<u64> = (0..50).map(|i| (i * 199 + 7) % 5000).collect();
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    let range = compressed.get_range(10, 30);
    let expected = &decompressed[10..30];
    assert_eq!(
        range, expected,
        "【边界】get_range 部分范围应与 decompress 切片一致"
    );
}

#[test]
fn get_range_with_prefix_sum() {
    let ids: Vec<u64> = (0..200).map(|i| i * 100).collect();
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    for (i, item) in decompressed.iter().enumerate().take(200) {
        assert_eq!(compressed.get(i), Some(*item), "get({i}) 应正确");
    }
}

#[test]
fn iter_matches_decompress() {
    let ids: Vec<u64> = (0..50).map(|i| (i * 337 + 13) % 2000).collect();
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    let iterated: Vec<u64> = compressed.iter().collect();
    assert_eq!(iterated, decompressed, "【功能】iter 应与 decompress 一致");
}

#[test]
fn compress_empty_ids() {
    let compressed = CompressedIdList::compress(&[]);
    assert!(compressed.is_empty());
    assert_eq!(compressed.len(), 0);
    assert!(compressed.decompress().is_empty());
}

// ──────────────────────────────────────────────
// 3. CompressedNeighborList 边界测试
// ──────────────────────────────────────────────

#[test]
fn compressed_neighbor_list_roundtrip() {
    let neighbors = vec![vec![1u32, 3, 5], vec![2u32, 4], vec![6u32]];
    let cnl = CompressedNeighborList::compress_neighbors(&neighbors);
    assert_eq!(cnl.num_layers(), 3, "【功能】层数应正确");
    for (i, expected) in neighbors.iter().enumerate() {
        let mut actual = cnl.decompress_layer(i);
        actual.sort_unstable();
        let mut expected_sorted = expected.clone();
        expected_sorted.sort_unstable();
        assert_eq!(actual, expected_sorted, "【功能】第 {i} 层往返应一致");
    }
}

#[test]
fn compressed_neighbor_list_empty() {
    let cnl = CompressedNeighborList::compress_neighbors(&[]);
    assert_eq!(cnl.num_layers(), 0);
    assert!(cnl.decompress_layer(0).is_empty());
    assert_eq!(cnl.layer_len(0), 0);
}

#[test]
fn compressed_neighbor_list_oob_layer() {
    let cnl = CompressedNeighborList::compress_neighbors(&[vec![1u32, 2, 3]]);
    assert!(
        cnl.decompress_layer(99).is_empty(),
        "【边界】越界层应返回空"
    );
    assert_eq!(cnl.layer_len(99), 0, "【边界】越界层长度应为 0");
}

// ──────────────────────────────────────────────
// 4. CompressedInvertedList 边界测试
// ──────────────────────────────────────────────

#[test]
fn compressed_inverted_list_roundtrip_uniform() {
    let entries: Vec<(u64, Vec<u8>)> = (0..10)
        .map(|i| (i as u64, vec![(i % 256) as u8; 8]))
        .collect();
    let cil = CompressedInvertedList::compress(&entries);
    assert_eq!(cil.len(), 10, "【功能】元素数量应正确");
    let decompressed = cil.decompress();
    assert_eq!(decompressed.len(), 10);
    for (i, (id, code)) in decompressed.iter().enumerate() {
        assert_eq!(*id, i as u64, "【功能】ID 应正确");
        assert_eq!(code.len(), 8, "【功能】码长应正确");
    }
}

#[test]
fn compressed_inverted_list_empty() {
    let cil = CompressedInvertedList::compress(&[]);
    assert!(cil.is_empty());
    assert_eq!(cil.len(), 0);
    assert!(cil.decompress().is_empty());
}

#[test]
fn compressed_inverted_list_single_entry_empty_code() {
    let cil = CompressedInvertedList::compress(&[(1u64, vec![])]);
    assert_eq!(cil.len(), 1);
    let decompressed = cil.decompress();
    assert_eq!(decompressed.len(), 1);
    assert_eq!(decompressed[0].0, 1);
    assert!(decompressed[0].1.is_empty());
}

#[test]
fn compressed_inverted_list_get_code_oob() {
    let entries: Vec<(u64, Vec<u8>)> = (0..5).map(|i| (i, vec![i as u8; 4])).collect();
    let cil = CompressedInvertedList::compress(&entries);
    assert!(
        cil.get_code(99).is_empty(),
        "【边界】越界 get_code 应返回空"
    );
}

#[test]
fn compressed_inverted_list_mixed_code_lengths_no_panic() {
    // BugHunt-10 BUG-3: 不一致的码长导致静默数据错位
    // 修复后：截断/填充至一致长度，不再 panic 或数据错位
    let entries: Vec<(u64, Vec<u8>)> =
        vec![(1, vec![0, 1, 2]), (2, vec![3, 4]), (3, vec![5, 6, 7, 8])];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        CompressedInvertedList::compress(&entries)
    }));
    assert!(result.is_ok(), "【异常】不一致码长不应 panic");
    let cil = result.unwrap();
    let decompressed = cil.decompress();
    assert!(!decompressed.is_empty(), "【异常】解压后应至少有一条目");
    assert_eq!(decompressed[0].0, 1, "【异常】首条目 ID 应正确");
}

// ──────────────────────────────────────────────
// 5. IvfPqIndex 边界测试
// ──────────────────────────────────────────────

fn make_training_data(dim: usize, count: usize) -> Vec<Vec<f32>> {
    (0..count)
        .map(|i| (0..dim).map(|j| ((i * 7 + j * 13) % 100) as f32).collect())
        .collect()
}

#[test]
fn train_nlist_zero_no_panic() {
    // BugHunt-10 BUG-4: nlist=0 导致 kmeans_assign_clusters 中 clusters[0] panic
    // 修复后：kmeans_validate_config 拒绝 nlist=0
    let config = IvfPqConfig {
        nlist: 0,
        nprobe: 1,
        m: 8,
        dim: 128,
        metric: DistanceMetric::L2,
        kmeans_iters: 10,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(128, 100);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.train(&data);
    }));
    assert!(result.is_ok(), "【异常】nlist=0 训练不应 panic");
    assert!(!idx.is_trained(), "【异常】nlist=0 时不应标记为已训练");
}

#[test]
fn train_empty_data_no_panic() {
    let config = IvfPqConfig {
        nlist: 16,
        nprobe: 4,
        m: 8,
        dim: 128,
        metric: DistanceMetric::L2,
        kmeans_iters: 10,
    };
    let mut idx = IvfPqIndex::new(config);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.train(&[]);
    }));
    assert!(result.is_ok(), "【异常】空训练数据不应 panic");
}

#[test]
fn train_dim_not_divisible_by_m_skips() {
    let config = IvfPqConfig {
        nlist: 8,
        nprobe: 2,
        m: 7,
        dim: 100, // 100 不能被 7 整除
        metric: DistanceMetric::L2,
        kmeans_iters: 10,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(100, 200);
    idx.train(&data);
    assert!(!idx.is_trained(), "【边界】dim 不被 m 整除时应跳过训练");
}

#[test]
fn train_data_less_than_nlist_skips() {
    let config = IvfPqConfig {
        nlist: 100,
        nprobe: 4,
        m: 8,
        dim: 64,
        metric: DistanceMetric::L2,
        kmeans_iters: 10,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(64, 10); // 10 < 100
    idx.train(&data);
    assert!(!idx.is_trained(), "【边界】数据量 < nlist 时应跳过训练");
}

#[test]
fn train_normal_then_search() {
    let config = IvfPqConfig {
        nlist: 8,
        nprobe: 2,
        m: 8,
        dim: 64,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(64, 200);
    idx.train(&data);
    assert!(idx.is_trained(), "【功能】正常训练后应标记为已训练");

    // 插入向量
    let v = (0..64).map(|i| (i as f32) * 0.1).collect::<Vec<_>>();
    assert!(idx.insert(1, v.clone()), "【功能】训练后插入应成功");
    assert_eq!(idx.len(), 1);

    // 搜索（不应 panic）
    let results = idx.search(&v, 1);
    assert!(
        results.is_empty() || results.len() <= 1,
        "【功能】搜索不应 panic"
    );
}

#[test]
fn insert_before_train_returns_false() {
    let config = IvfPqConfig::default();
    let mut idx = IvfPqIndex::new(config);
    assert!(
        !idx.insert(1, vec![0.0f32; 128]),
        "【边界】未训练时插入应返回 false"
    );
}

#[test]
fn insert_wrong_dim_returns_false() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 1,
        m: 8,
        dim: 64,
        metric: DistanceMetric::L2,
        kmeans_iters: 3,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(64, 100);
    idx.train(&data);
    assert!(
        !idx.insert(1, vec![0.0f32; 32]),
        "【边界】维度不匹配插入应返回 false"
    );
}

#[test]
fn remove_existing_vector() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 1,
        m: 8,
        dim: 32,
        metric: DistanceMetric::L2,
        kmeans_iters: 3,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(32, 100);
    idx.train(&data);
    let v = (0..32).map(|i| (i as f32) * 0.5).collect::<Vec<_>>();
    idx.insert(42, v.clone());
    assert_eq!(idx.len(), 1);
    assert!(idx.remove(42), "【功能】删除已存在向量应返回 true");
    assert_eq!(idx.len(), 0);
}

#[test]
fn remove_nonexistent_returns_false() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 1,
        m: 8,
        dim: 32,
        metric: DistanceMetric::L2,
        kmeans_iters: 3,
    };
    let mut idx = IvfPqIndex::new(config);
    let data = make_training_data(32, 100);
    idx.train(&data);
    assert!(!idx.remove(999), "【边界】删除不存在向量应返回 false");
}
