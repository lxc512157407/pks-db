#![cfg(feature = "crypto-gm")]
//! GPU 模块测试 - 多维度覆盖率驱动生成
//!
//! 覆盖向量距离、SM2/SM9标量乘法、SM3哈希、BM25评分等核心功能
//! 包含：1D/2D/4D/8D/16D/32D/64D/128D/256D/512D/1024D/2048D 等多维度测试

use pks_db::storage::gpu::{
    Bm25BatchInput, Bm25BatchParams, CpuExecutor, GpuExecutor, batch_bm25_score,
    batch_sm2_scalar_mul, batch_sm3_hash, batch_sm9_scalar_mul,
};

// ============================================================================
// 维度测试：从 1D 到 2048D
// ============================================================================

/// 测试 1D 向量距离
#[test]
fn test_distance_1d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32];
    let data = vec![3.0f32, -4.0f32, 5.0f32]; // 3个1D向量
    let distances = executor.batch_distance(&query, &data, 1);

    assert_eq!(distances.len(), 3);
    assert!((distances[0] - 3.0).abs() < 0.001);
    assert!((distances[1] - 4.0).abs() < 0.001);
    assert!((distances[2] - 5.0).abs() < 0.001);
}

/// 测试 2D 向量距离
#[test]
fn test_distance_2d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32, 0.0f32];
    let data = vec![3.0f32, 4.0f32, 1.0f32, 0.0f32, 0.0f32, 1.0f32];
    let distances = executor.batch_distance(&query, &data, 2);

    assert_eq!(distances.len(), 3);
    assert!((distances[0] - 5.0).abs() < 0.001); // sqrt(9+16)
    assert!((distances[1] - 1.0).abs() < 0.001); // sqrt(1+0)
    assert!((distances[2] - 1.0).abs() < 0.001); // sqrt(0+1)
}

/// 测试 4D 向量距离
#[test]
fn test_distance_4d() {
    let executor = CpuExecutor;
    let query = vec![1.0f32; 4];
    // 3个4D向量: [2,2,2,2], [1,1,1,1], [0,0,0,0]
    let mut data = vec![2.0f32; 4];
    data.extend(vec![1.0f32; 4]);
    data.extend(vec![0.0f32; 4]);
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 3);
    // distance = sqrt(4*1) = 2
    assert!((distances[0] - 2.0).abs() < 0.001);
    assert!((distances[1] - 0.0).abs() < 0.001);
    assert!((distances[2] - 2.0).abs() < 0.001);
}

/// 测试 8D 向量距离
#[test]
fn test_distance_8d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 8];
    let data = vec![1.0f32; 8]; // 1个8D向量，全是1
    let distances = executor.batch_distance(&query, &data, 8);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - (8.0_f32.sqrt())).abs() < 0.001);
}

/// 测试 16D 向量距离
#[test]
fn test_distance_16d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 16];
    let data: Vec<f32> = (0..16).map(|i| i as f32).collect();
    let distances = executor.batch_distance(&query, &data, 16);

    assert_eq!(distances.len(), 1);
    // sqrt(0+1+4+9+16+25+36+49+64+81+100+121+144+169+196+225) = sqrt(1240)
    let expected = 1240.0_f32.sqrt();
    assert!((distances[0] - expected).abs() < 0.1);
}

/// 测试 32D 向量距离
#[test]
fn test_distance_32d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 32];
    let data: Vec<f32> = (0..64).map(|i| i as f32).collect(); // 2个32D向量
    let distances = executor.batch_distance(&query, &data, 32);

    assert_eq!(distances.len(), 2);
    // 每个向量的L2范数
    let sum1: f32 = (0..32).map(|i| (i as f32).powi(2)).sum::<f32>().sqrt();
    let sum2: f32 = (32..64).map(|i| (i as f32).powi(2)).sum::<f32>().sqrt();
    assert!((distances[0] - sum1).abs() < 0.1);
    assert!((distances[1] - sum2).abs() < 0.1);
}

/// 测试 64D 向量距离
#[test]
fn test_distance_64d() {
    let executor = CpuExecutor;
    let query = vec![1.0f32; 64];
    let data = vec![0.0f32; 64]; // 全0向量
    let distances = executor.batch_distance(&query, &data, 64);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - 8.0).abs() < 0.001); // sqrt(64)
}

/// 测试 128D 向量距离
#[test]
fn test_distance_128d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 128];
    let data: Vec<f32> = (0..256).map(|_| 1.0f32).collect(); // 2个128D向量
    let distances = executor.batch_distance(&query, &data, 128);

    assert_eq!(distances.len(), 2);
    let expected = (128.0_f32).sqrt(); // sqrt(128*1)
    assert!((distances[0] - expected).abs() < 0.1);
    assert!((distances[1] - expected).abs() < 0.1);
}

/// 测试 256D 向量距离
#[test]
fn test_distance_256d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 256];
    let data: Vec<f32> = (0..512).map(|i| (i % 2) as f32).collect(); // 交替0,1
    let distances = executor.batch_distance(&query, &data, 256);

    assert_eq!(distances.len(), 2);
    let expected = (128.0_f32).sqrt(); // 128个1
    assert!((distances[0] - expected).abs() < 0.1);
}

/// 测试 512D 向量距离
#[test]
fn test_distance_512d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 512];
    let data: Vec<f32> = vec![1.0f32; 512]; // 1个512D向量
    let distances = executor.batch_distance(&query, &data, 512);

    assert_eq!(distances.len(), 1);
    let expected = (512.0_f32).sqrt();
    assert!((distances[0] - expected).abs() < 0.5);
}

/// 测试 1024D 向量距离
#[test]
fn test_distance_1024d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 1024];
    let data: Vec<f32> = vec![2.0f32; 1024];
    let distances = executor.batch_distance(&query, &data, 1024);

    assert_eq!(distances.len(), 1);
    let expected = (1024.0 * 4.0_f32).sqrt(); // sqrt(1024 * 4)
    assert!((distances[0] - expected).abs() < 1.0);
}

/// 测试 2048D 向量距离
#[test]
fn test_distance_2048d() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 2048];
    let data: Vec<f32> = vec![1.0f32; 2048];
    let distances = executor.batch_distance(&query, &data, 2048);

    assert_eq!(distances.len(), 1);
    let expected = (2048.0_f32).sqrt();
    assert!((distances[0] - expected).abs() < 2.0);
}

// ============================================================================
// 批量大小测试：1到10000个向量
// ============================================================================

/// 测试单个向量
#[test]
fn test_batch_single_vector() {
    let executor = CpuExecutor;
    let query = vec![0.0f32, 0.0f32];
    let data = vec![3.0f32, 4.0f32];
    let distances = executor.batch_distance(&query, &data, 2);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - 5.0).abs() < 0.001);
}

/// 测试10个向量
#[test]
fn test_batch_10_vectors() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    let data: Vec<f32> = (0..40).map(|i| (i as f32) * 0.1).collect();
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 10);
    for d in &distances {
        assert!(d.is_finite());
    }
}

/// 测试100个向量
#[test]
fn test_batch_100_vectors() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 8];
    let data: Vec<f32> = (0..800).map(|_| 1.0f32).collect();
    let distances = executor.batch_distance(&query, &data, 8);

    assert_eq!(distances.len(), 100);
    let expected = (8.0_f32).sqrt();
    for d in &distances {
        assert!((d - expected).abs() < 0.01);
    }
}

/// 测试1000个向量
#[test]
fn test_batch_1000_vectors() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 16];
    let data: Vec<f32> = (0..16000).map(|i| (i % 10) as f32).collect();
    let distances = executor.batch_distance(&query, &data, 16);

    assert_eq!(distances.len(), 1000);
    for d in &distances {
        assert!(d.is_finite() && *d >= 0.0);
    }
}

/// 测试5000个向量
#[test]
fn test_batch_5000_vectors() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 32];
    let data: Vec<f32> = (0..160000).map(|i| ((i * 7) % 100) as f32 * 0.1).collect();
    let distances = executor.batch_distance(&query, &data, 32);

    assert_eq!(distances.len(), 5000);
}

/// 测试10000个向量
#[test]
fn test_batch_10000_vectors() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 64];
    let data: Vec<f32> = (0..640000).map(|i| (i % 256) as f32 * 0.01).collect();
    let distances = executor.batch_distance(&query, &data, 64);

    assert_eq!(distances.len(), 10000);
}

// ============================================================================
// 特殊值测试：NaN、Inf、负数、零
// ============================================================================

/// 测试全零向量
#[test]
fn test_zero_vector() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    let data = vec![0.0f32; 4];
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - 0.0).abs() < 0.001);
}

/// 测试相同向量（距离为0）
#[test]
fn test_identical_vectors() {
    let executor = CpuExecutor;
    let query = vec![1.0f32, 2.0f32, 3.0f32, 4.0f32];
    let data = vec![1.0f32, 2.0f32, 3.0f32, 4.0f32];
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - 0.0).abs() < 0.001);
}

/// 测试负数值
#[test]
fn test_negative_values() {
    let executor = CpuExecutor;
    let query = vec![-1.0f32, -1.0f32];
    let data = vec![1.0f32, 1.0f32];
    let distances = executor.batch_distance(&query, &data, 2);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - 2.828).abs() < 0.01); // sqrt(8) ≈ 2.828
}

/// 测试极大值
#[test]
fn test_large_values() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    let data = vec![1e10f32; 4];
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 1);
    assert!(distances[0].is_finite());
}

/// 测试极小值
#[test]
fn test_small_values() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    let data = vec![1e-10f32; 4];
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 1);
    let expected = (4.0 * 1e-20_f32).sqrt();
    assert!((distances[0] - expected).abs() < 1e-10);
}

/// 测试混合大小值
#[test]
fn test_mixed_magnitude() {
    let executor = CpuExecutor;
    let query = vec![1e10f32; 2];
    let data = vec![-1e10f32, 1e-10f32];
    let distances = executor.batch_distance(&query, &data, 2);

    assert_eq!(distances.len(), 1);
    assert!(distances[0].is_finite());
}

/// 测试全1向量
#[test]
fn test_ones_vector() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 8];
    let data = vec![1.0f32; 8];
    let distances = executor.batch_distance(&query, &data, 8);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - (8.0_f32).sqrt()).abs() < 0.001);
}

/// 测试单位向量
#[test]
fn test_unit_vector() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    let data = vec![0.5f32, 0.5f32, 0.5f32, 0.5f32]; // 单位向量的2倍
    let distances = executor.batch_distance(&query, &data, 4);

    assert_eq!(distances.len(), 1);
    let expected = 1.0_f32; // sqrt(0.25*4) = 1
    assert!((distances[0] - expected).abs() < 0.001);
}

// ============================================================================
// BM25 边界测试
// ============================================================================

/// 测试单文档 BM25
#[test]
fn test_bm25_single_doc() {
    let input = Bm25BatchInput {
        tf: vec![5.0f32],
        doc_len: vec![100.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 1);
    assert!(scores[0].is_finite());
}

/// 测试空文档
#[test]
fn test_bm25_empty_doc() {
    let input = Bm25BatchInput {
        tf: vec![],
        doc_len: vec![],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert!(scores.is_empty());
}

/// 测试不同 k1 参数
#[test]
fn test_bm25_k1_variants() {
    let base_input = Bm25BatchInput {
        tf: vec![3.0f32, 5.0f32],
        doc_len: vec![100.0f32, 100.0f32],
    };

    for k1 in [0.0, 0.5, 1.0, 1.5, 2.0, 5.0] {
        let params = Bm25BatchParams {
            k1,
            b: 0.75,
            avgdl: 100.0,
            idf: 2.0,
        };
        let scores = batch_bm25_score(&base_input, &params);
        assert_eq!(scores.len(), 2);
        for s in &scores {
            assert!(s.is_finite());
        }
    }
}

/// 测试不同 b 参数
#[test]
fn test_bm25_b_variants() {
    let base_input = Bm25BatchInput {
        tf: vec![3.0f32, 5.0f32],
        doc_len: vec![100.0f32, 200.0f32],
    };

    for b in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let params = Bm25BatchParams {
            k1: 1.2,
            b,
            avgdl: 150.0,
            idf: 2.0,
        };
        let scores = batch_bm25_score(&base_input, &params);
        assert_eq!(scores.len(), 2);
    }
}

/// 测试零 IDF
#[test]
fn test_bm25_zero_idf() {
    let input = Bm25BatchInput {
        tf: vec![5.0f32, 10.0f32],
        doc_len: vec![100.0f32, 100.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 0.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 2);
    for s in &scores {
        assert!((s - 0.0).abs() < 0.001); // IDF=0 应该产生0分数
    }
}

/// 测试零 avgdl
#[test]
fn test_bm25_zero_avgdl() {
    let input = Bm25BatchInput {
        tf: vec![5.0f32],
        doc_len: vec![100.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 0.0, // 零avgdl
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 1);
    assert!(scores[0].is_finite()); // 应该使用max(0.001)防止除零
}

/// 测试超长文档
#[test]
fn test_bm25_very_long_doc() {
    let input = Bm25BatchInput {
        tf: vec![1000.0f32],
        doc_len: vec![1_000_000.0f32], // 100万词的文档
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 1);
    assert!(scores[0].is_finite());
}

/// 测试零长度文档
#[test]
fn test_bm25_zero_length_doc() {
    let input = Bm25BatchInput {
        tf: vec![0.0f32],
        doc_len: vec![0.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 100.0,
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 1);
    assert!(scores[0].is_finite());
}

/// 测试大量文档（5000个）
#[test]
fn test_bm25_large_batch() {
    let count = 5000;
    let input = Bm25BatchInput {
        tf: (0..count).map(|i| (i % 100) as f32).collect(),
        doc_len: (0..count).map(|_| 200.0f32).collect(),
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 200.0,
        idf: 3.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), count);
}

// ============================================================================
// SM3 哈希测试
// ============================================================================

/// 测试单块哈希
#[test]
fn test_sm3_single_block() {
    let messages = vec![0u32; 16];
    let hash = batch_sm3_hash(&messages);

    assert_eq!(hash.len(), 8);
}

/// 测试多块哈希
#[test]
fn test_sm3_multi_block() {
    let messages: Vec<u32> = (0..64).collect(); // 4块
    let hash = batch_sm3_hash(&messages);

    assert_eq!(hash.len(), 32); // 4 * 8
}

/// 测试非零数据哈希
#[test]
fn test_sm3_nonzero_data() {
    let messages: Vec<u32> = (1..17).collect();
    let hash = batch_sm3_hash(&messages);

    assert_eq!(hash.len(), 8);
    assert!(!hash.iter().all(|&x| x == 0));
}

/// 测试全F数据哈希
#[test]
fn test_sm3_all_ones() {
    let messages = vec![0xFFFFFFFFu32; 16];
    let hash = batch_sm3_hash(&messages);

    assert_eq!(hash.len(), 8);
}

// ============================================================================
// SM2/SM9 标量乘法测试
// ============================================================================

/// 测试 SM2 标量 k=0
#[test]
fn test_sm2_scalar_zero() {
    let gx: [u32; 8] = [1u32; 8];
    let gy: [u32; 8] = [1u32; 8];
    let scalars = vec![0u32; 8];

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    assert_eq!(result.result_inf[0], 1); // 无穷远点
}

/// 测试 SM2 标量 k=1
#[test]
fn test_sm2_scalar_one() {
    let gx: [u32; 8] = [1u32; 8];
    let gy: [u32; 8] = [1u32; 8];
    let scalars = vec![1u32, 0, 0, 0, 0, 0, 0, 0];

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    assert_eq!(result.result_x.len(), 8);
    assert_eq!(result.result_y.len(), 8);
}

/// 测试 SM2 批量计算
#[test]
fn test_sm2_batch() {
    let gx: [u32; 8] = [1u32; 8];
    let gy: [u32; 8] = [1u32; 8];
    // 3个标量：k=1, k=2, k=3
    let scalars = vec![
        1u32, 0, 0, 0, 0, 0, 0, 0, // k1
        2u32, 0, 0, 0, 0, 0, 0, 0, // k2
        3u32, 0, 0, 0, 0, 0, 0, 0, // k3
    ];

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    assert_eq!(result.result_inf.len(), 3);
}

/// 测试 SM9 标量乘法
#[test]
fn test_sm9_scalar_mul() {
    let gx: [u32; 8] = [1u32; 8];
    let gy: [u32; 8] = [1u32; 8];
    let scalars = vec![1u32, 0, 0, 0, 0, 0, 0, 0];

    let result = batch_sm9_scalar_mul(&scalars, &gx, &gy);

    assert_eq!(result.result_x.len(), 8);
    assert_eq!(result.result_y.len(), 8);
}

// ============================================================================
// 异常和边界测试
// ============================================================================

/// 测试 dim=0
#[test]
fn test_distance_dim_zero() {
    let executor = CpuExecutor;
    let query = vec![];
    let data = vec![];
    let distances = executor.batch_distance(&query, &data, 0);

    assert!(distances.is_empty());
}

/// 测试空数据
#[test]
fn test_distance_empty_data() {
    let executor = CpuExecutor;
    let query = vec![1.0f32, 2.0f32];
    let data = vec![];
    let distances = executor.batch_distance(&query, &data, 2);

    assert!(distances.is_empty());
}

/// 测试 doc_len 比 tf 长
#[test]
fn test_bm25_doc_len_longer() {
    let input = Bm25BatchInput {
        tf: vec![1.0f32, 2.0f32],
        doc_len: vec![10.0f32, 20.0f32, 30.0f32], // 比tf长
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 20.0,
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 2);
}

/// 测试 tf 比 doc_len 长
#[test]
fn test_bm25_tf_longer() {
    let input = Bm25BatchInput {
        tf: vec![1.0f32, 2.0f32, 3.0f32], // 比doc_len长
        doc_len: vec![10.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 10.0,
        idf: 2.0,
    };
    let scores = batch_bm25_score(&input, &params);

    assert_eq!(scores.len(), 3);
    // 使用 avgdl 作为默认值
}

/// 测试 SM3 不完整块
#[test]
fn test_sm3_partial_blocks() {
    // 1.5 块 = 24 u32
    let messages: Vec<u32> = (0..24).collect();
    let hash = batch_sm3_hash(&messages);

    // 应该只处理完整的1块
    assert_eq!(hash.len(), 8);
}

// ============================================================================
// 集成测试
// ============================================================================

/// 测试距离排序
#[test]
fn test_distance_sorting() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    // 生成距离递增的向量
    let data: Vec<f32> = vec![
        1.0f32, 0.0f32, 0.0f32, 0.0f32, // 距离=1
        2.0f32, 0.0f32, 0.0f32, 0.0f32, // 距离=2
        3.0f32, 0.0f32, 0.0f32, 0.0f32, // 距离=3
    ];
    let distances = executor.batch_distance(&query, &data, 4);

    assert!(distances[0] < distances[1]);
    assert!(distances[1] < distances[2]);
}

/// 测试 Top-K 查询
#[test]
fn test_top_k_query() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    let data: Vec<f32> = (0..40).map(|i| (10.0 - i as f32 / 4.0).abs()).collect();

    let distances = executor.batch_distance(&query, &data, 4);

    let mut indexed: Vec<_> = distances.iter().enumerate().collect();
    indexed.sort_by(|a, b| a.1.partial_cmp(b.1).unwrap());

    // 验证排序
    for i in 1..indexed.len() {
        assert!(indexed[i - 1].1 <= indexed[i].1);
    }
}

/// 测试向量归一化
#[test]
fn test_vector_normalization() {
    let executor = CpuExecutor;
    let query = vec![0.0f32; 4];
    // L2范数为1的向量
    let data = vec![0.5f32, 0.5f32, 0.5f32, 0.5f32];
    let distances = executor.batch_distance(&query, &data, 4);

    assert!((distances[0] - 1.0).abs() < 0.001);
}

/// 测试批量处理性能
#[test]
fn test_batch_performance() {
    let executor = CpuExecutor;
    let dim = 128;
    let count = 1000;

    let query = vec![0.0f32; dim];
    let data: Vec<f32> = (0..count * dim).map(|i| (i % 100) as f32 * 0.1).collect();

    let start = std::time::Instant::now();
    let distances = executor.batch_distance(&query, &data, dim);
    let elapsed = start.elapsed();

    assert_eq!(distances.len(), count);
    println!("批量处理 {}x{} 维向量，耗时: {:?}", count, dim, elapsed);
}

/// 测试 CPU 执行器多接口
#[test]
fn test_cpu_executor_interfaces() {
    let executor = CpuExecutor;

    // 测试 batch_distance
    let dist = executor.batch_distance(&[0.0f32, 0.0f32], &[3.0f32, 4.0f32], 2);
    assert_eq!(dist.len(), 1);

    // 测试 batch_bm25_score
    let input = Bm25BatchInput {
        tf: vec![1.0f32, 2.0f32],
        doc_len: vec![10.0f32, 20.0f32],
    };
    let params = Bm25BatchParams {
        k1: 1.2,
        b: 0.75,
        avgdl: 15.0,
        idf: 2.0,
    };
    let scores = executor.batch_bm25_score(&input, &params);
    assert_eq!(scores.len(), 2);
}

/// 测试边界值：最大维度
#[test]
fn test_max_dim_reasonable() {
    let executor = CpuExecutor;
    let dim = 4096;
    let query = vec![0.0f32; dim];
    let data = vec![1.0f32; dim];

    let distances = executor.batch_distance(&query, &data, dim);
    assert_eq!(distances.len(), 1);
}

/// 测试边界值：最小正数
#[test]
fn test_min_positive_float() {
    let executor = CpuExecutor;
    let query = vec![0.0f32];
    let data = vec![f32::MIN_POSITIVE];

    let distances = executor.batch_distance(&query, &data, 1);
    assert!(distances[0].is_finite());
}

/// 测试负无穷和正无穷
#[test]
fn test_infinity_handling() {
    let executor = CpuExecutor;
    // 2个向量，每个向量2维
    let query = vec![0.0f32; 2];
    let data = vec![
        f32::INFINITY,
        0.0f32, // 第一个向量
        0.0f32,
        f32::NEG_INFINITY, // 第二个向量
    ];

    let distances = executor.batch_distance(&query, &data, 2);
    assert_eq!(distances.len(), 2);
    assert!(distances[0].is_infinite());
    assert!(distances[1].is_infinite());
}
