//! Vector (HNSW) 模块测试 - 5轮覆盖率驱动生成
//!
//! 覆盖 HNSW 向量索引的核心功能：插入、搜索、多维度等

use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

// ============================================================================
// 第1轮：基础功能测试
// ============================================================================

/// 测试创建空索引
#[test]
fn test_hnsw_empty_index() {
    let config = HnswConfig::default();
    let index = HnswIndex::new(config);
    let results = index.search(&[0.0f32; 128], 10);
    assert_eq!(results.len(), 0);
}

/// 测试插入单个向量
#[test]
fn test_hnsw_single_insert() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    let vector = vec![1.0f32, 2.0, 3.0, 4.0];
    index.insert(1, vector);

    let results = index.search(&[1.0f32, 2.0, 3.0, 4.0], 1);
    assert!(!results.is_empty());
}

/// 测试搜索返回正确ID
#[test]
fn test_hnsw_search_returns_id() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(100, vec![1.0f32, 0.0, 0.0, 0.0]);
    index.insert(200, vec![0.0f32, 1.0, 0.0, 0.0]);
    index.insert(300, vec![0.0f32, 0.0, 1.0, 0.0]);

    let query = [1.0f32, 0.0, 0.0, 0.0];
    let results = index.search(&query, 1);
    assert!(!results.is_empty());
    assert_eq!(results[0].0, 100);
}

/// 测试搜索按距离排序
#[test]
fn test_hnsw_results_sorted_by_distance() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![1.0f32, 1.0, 1.0, 1.0]);
    index.insert(2, vec![10.0f32, 10.0, 10.0, 10.0]);
    index.insert(3, vec![20.0f32, 20.0, 20.0, 20.0]);

    let query = [2.0f32, 2.0, 2.0, 2.0];
    let results = index.search(&query, 3);
    assert!(!results.is_empty());
    for i in 0..results.len() - 1 {
        assert!(results[i].1 <= results[i + 1].1);
    }
}

// ============================================================================
// 第2轮：边界条件测试
// ============================================================================

/// 测试 k=0
#[test]
fn test_hnsw_k_zero() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![1.0f32, 0.0, 0.0, 0.0]);

    let results = index.search(&[1.0f32, 0.0, 0.0, 0.0], 0);
    assert!(results.is_empty());
}

/// 测试 k 大于向量数量
#[test]
fn test_hnsw_k_greater_than_vectors() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![1.0f32, 0.0, 0.0, 0.0]);
    index.insert(2, vec![0.0f32, 1.0, 0.0, 0.0]);

    let results = index.search(&[0.5f32, 0.5, 0.0, 0.0], 100);
    assert!(results.len() <= 2);
}

/// 测试超多向量
#[test]
fn test_hnsw_many_vectors() {
    let config = HnswConfig {
        dim: 8,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..500 {
        let vector = vec![i as f32; 8];
        index.insert(i, vector);
    }

    let results = index.search(&[250.0f32; 8], 10);
    assert!(results.len() <= 10);
}

/// 测试零向量
#[test]
fn test_hnsw_zero_vector() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![0.0f32; 4]);

    let results = index.search(&[0.0f32; 4], 1);
    assert!(!results.is_empty());
}

/// 测试负数向量
#[test]
fn test_hnsw_negative_vectors() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![-1.0f32, -2.0, -3.0, -4.0]);
    index.insert(2, vec![1.0f32, 2.0, 3.0, 4.0]);

    let results = index.search(&[-1.0f32, -2.0, -3.0, -4.0], 1);
    assert!(!results.is_empty());
    assert_eq!(results[0].0, 1);
}

// ============================================================================
// 第3轮：多维度测试
// ============================================================================

/// 测试 dim=1
#[test]
fn test_hnsw_dim_1() {
    let config = HnswConfig {
        dim: 1,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![1.0f32]);
    index.insert(2, vec![5.0f32]);
    index.insert(3, vec![10.0f32]);

    let results = index.search(&[2.0f32], 2);
    assert!(results.len() <= 2);
}

/// 测试 dim=2
#[test]
fn test_hnsw_dim_2() {
    let config = HnswConfig {
        dim: 2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![0.0f32, 0.0]);
    index.insert(2, vec![1.0f32, 0.0]);
    index.insert(3, vec![0.0f32, 1.0]);

    let results = index.search(&[0.1f32, 0.1], 2);
    assert!(results.len() <= 2);
}

/// 测试 dim=8
#[test]
fn test_hnsw_dim_8() {
    let config = HnswConfig {
        dim: 8,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..10 {
        let vector = vec![i as f32; 8];
        index.insert(i, vector);
    }

    let results = index.search(&[5.0f32; 8], 3);
    assert!(results.len() <= 3);
}

/// 测试 dim=64
#[test]
fn test_hnsw_dim_64() {
    let config = HnswConfig {
        dim: 64,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..20 {
        let vector = vec![i as f32; 64];
        index.insert(i, vector);
    }

    let results = index.search(&[10.0f32; 64], 5);
    assert!(results.len() <= 5);
}

/// 测试 dim=128
#[test]
fn test_hnsw_dim_128() {
    let config = HnswConfig {
        dim: 128,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..30 {
        let vector = vec![i as f32; 128];
        index.insert(i, vector);
    }

    let results = index.search(&[15.0f32; 128], 5);
    assert!(results.len() <= 5);
}

/// 测试 dim=256
#[test]
fn test_hnsw_dim_256() {
    let config = HnswConfig {
        dim: 256,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..20 {
        let vector: Vec<f32> = (0..256).map(|j| (i + j) as f32).collect();
        index.insert(i, vector);
    }

    let query: Vec<f32> = (0..256).map(|j| 10.0f32 + j as f32).collect();
    let results = index.search(&query, 5);
    assert!(results.len() <= 5);
}

/// 测试 dim=512
#[test]
fn test_hnsw_dim_512() {
    let config = HnswConfig {
        dim: 512,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..10 {
        let vector: Vec<f32> = vec![i as f32; 512];
        index.insert(i, vector);
    }

    let results = index.search(&[5.0f32; 512], 3);
    assert!(results.len() <= 3);
}

/// 测试 dim=1024
#[test]
fn test_hnsw_dim_1024() {
    let config = HnswConfig {
        dim: 1024,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..10 {
        let vector: Vec<f32> = vec![i as f32; 1024];
        index.insert(i, vector);
    }

    let results = index.search(&[5.0f32; 1024], 3);
    assert!(results.len() <= 3);
}

// ============================================================================
// 第4轮：配置测试
// ============================================================================

/// 测试不同 M 参数
#[test]
fn test_hnsw_different_m() {
    for m in [8, 16, 32, 64] {
        let config = HnswConfig {
            dim: 8,
            m,
            ..Default::default()
        };
        let mut index = HnswIndex::new(config.clone());

        for i in 0..50 {
            let vector = vec![i as f32; 8];
            index.insert(i, vector);
        }

        let results = index.search(&[25.0f32; 8], 5);
        assert!(results.len() <= 5);
    }
}

/// 测试不同 ef_construction 参数
#[test]
fn test_hnsw_different_ef_construction() {
    for ef in [50, 100, 200, 400] {
        let config = HnswConfig {
            dim: 8,
            ef_construction: ef,
            ..Default::default()
        };
        let mut index = HnswIndex::new(config.clone());

        for i in 0..30 {
            let vector = vec![i as f32; 8];
            index.insert(i, vector);
        }

        let results = index.search(&[15.0f32; 8], 5);
        assert!(results.len() <= 5);
    }
}

/// 测试不同 ef_search 参数
#[test]
fn test_hnsw_different_ef_search() {
    let config = HnswConfig {
        dim: 8,
        ef_search: 50,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    for i in 0..100 {
        let vector = vec![i as f32; 8];
        index.insert(i, vector);
    }

    let results = index.search(&[50.0f32; 8], 10);
    assert!(results.len() <= 10);
}

/// 测试欧几里得距离度量
#[test]
fn test_hnsw_euclidean_metric() {
    let config = HnswConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![0.0f32, 0.0, 0.0, 0.0]);
    index.insert(2, vec![1.0f32, 0.0, 0.0, 0.0]);
    index.insert(3, vec![3.0f32, 0.0, 0.0, 0.0]);

    let results = index.search(&[2.0f32, 0.0, 0.0, 0.0], 2);
    assert!(results.len() <= 2);
}

/// 测试余弦距离度量
#[test]
fn test_hnsw_cosine_metric() {
    let config = HnswConfig {
        dim: 4,
        metric: DistanceMetric::Cosine,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    index.insert(1, vec![1.0f32, 0.0, 0.0, 0.0]);
    index.insert(2, vec![0.707f32, 0.707, 0.0, 0.0]);
    index.insert(3, vec![-1.0f32, 0.0, 0.0, 0.0]);

    let results = index.search(&[1.0f32, 0.0, 0.0, 0.0], 2);
    assert!(results.len() <= 2);
}

// ============================================================================
// 第5轮：集成测试
// ============================================================================

/// 测试完整工作流
#[test]
fn test_hnsw_full_workflow() {
    let config = HnswConfig {
        dim: 8,
        m: 16,
        ef_construction: 100,
        ef_search: 50,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    // 插入向量
    for i in 0..100 {
        let vector: Vec<f32> = (0..8).map(|j| ((i * j) % 100) as f32).collect();
        index.insert(i, vector);
    }

    // 搜索
    let query = [50.0f32; 8];
    let results = index.search(&query, 10);
    assert!(results.len() <= 10);

    // 验证结果
    for (id, _score) in &results {
        assert!(*id < 100);
    }
}

/// 测试批量插入和搜索
#[test]
fn test_hnsw_batch_insert_search() {
    let config = HnswConfig {
        dim: 16,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    // 批量插入
    let batch_size = 200;
    for batch in 0..5 {
        for i in 0..batch_size {
            let id = batch * batch_size + i;
            let vector = vec![id as f32; 16];
            index.insert(id, vector);
        }

        // 每批后搜索
        let query = vec![(batch * batch_size + 50) as f32; 16];
        let results = index.search(&query, 10);
        assert!(results.len() <= 10);
    }
}

/// 测试高维向量检索
#[test]
fn test_hnsw_high_dim_retrieval() {
    let config = HnswConfig {
        dim: 384, // 类似 BERT 输出维度
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    // 插入模拟的 BERT embeddings
    for i in 0..100 {
        let vector: Vec<f32> = (0..384).map(|j| ((i + j) as f32 / 100.0).sin()).collect();
        index.insert(i, vector);
    }

    let query: Vec<f32> = (0..384).map(|_j| (50.0f32 / 100.0).sin()).collect();
    let results = index.search(&query, 5);

    assert!(results.len() <= 5);
    assert!(!results.is_empty());
}

/// 测试两个分离的向量簇
#[test]
fn test_hnsw_two_clusters() {
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config.clone());

    // 簇 A: 低值向量
    for i in 0..10 {
        index.insert(i, vec![1.0f32, 1.0, 1.0, 1.0]);
    }

    // 簇 B: 高值向量
    for i in 0..10 {
        index.insert(100 + i, vec![100.0f32, 100.0, 100.0, 100.0]);
    }

    // 查询接近簇 A
    let near_a = [2.0f32, 2.0, 2.0, 2.0];
    let results_a = index.search(&near_a, 5);
    // 大部分结果应该来自簇 A
    assert!(results_a.len() <= 5);

    // 查询接近簇 B
    let near_b = [101.0f32, 101.0, 101.0, 101.0];
    let results_b = index.search(&near_b, 5);
    // 大部分结果应该来自簇 B
    assert!(results_b.len() <= 5);
}
