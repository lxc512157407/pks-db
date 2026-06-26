//! GPU 双缓冲流水线核心集成测试
//!
//! 迁移自 `src/storage/gpu/pipeline.rs` 内嵌测试（铁律 16：测试代码与正式代码分离）。
//! 覆盖 PipelineCore 双线程 Producer/Consumer 流水线的分块、排序、错误传播、极端边界。

use pks_db::storage::gpu::pipeline::PipelineCore;

/// 空数据应返回空结果（无 chunk 处理）
#[test]
fn pipeline_returns_empty_on_empty_data() {
    let results = PipelineCore::run(&[], 1024, 64, |_chunk| Ok(vec![])).unwrap();
    assert!(results.is_empty());
}

/// 正确切分 chunk（10 个向量 dim=2 chunk_size=4 → 3 chunks: 4+4+2）
#[test]
fn pipeline_chunks_correctly() {
    let data: Vec<f32> = (0..20).map(|i| i as f32).collect();
    let results = PipelineCore::run(&data, 4, 2, |chunk| Ok(vec![chunk.len() as f32])).unwrap();
    assert_eq!(results.len(), 3);
    // chunk 0: 4 vecs * 2 dim = 8 elements
    // chunk 1: 4 vecs * 2 dim = 8 elements
    // chunk 2: 2 vecs * 2 dim = 4 elements
    assert_eq!(results[0].distances, vec![8.0]);
    assert_eq!(results[1].distances, vec![8.0]);
    assert_eq!(results[2].distances, vec![4.0]);
}

/// 结果按 chunk 序号排列（保证 FIFO 不乱序）
#[test]
fn pipeline_results_are_ordered() {
    let data: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let results = PipelineCore::run(&data, 5, 2, |chunk| Ok(vec![chunk[0]])).unwrap();
    assert_eq!(results.len(), 10);
    for (i, r) in results.iter().enumerate() {
        assert_eq!(r.index, i, "结果应按 chunk 序排序");
    }
}

/// chunk_size=1 极端情况（每 chunk 单向量）
#[test]
fn pipeline_works_with_chunk_size_1() {
    let data: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0]; // 2 vecs dim=2
    let results = PipelineCore::run(&data, 1, 2, |chunk| Ok(vec![chunk[0]])).unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].distances, vec![1.0]);
    assert_eq!(results[1].distances, vec![3.0]);
}

/// compute_fn 错误正确传播（中断流水线）
#[test]
fn pipeline_propagates_compute_errors() {
    let data: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
    let result = PipelineCore::run(&data, 1, 2, |_chunk| Err("compute error".into()));
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("compute error"));
}

/// 大数据集正确处理（1000 向量 100 chunks，验证流水线稳定性）
#[test]
fn pipeline_handles_large_dataset() {
    let total = 1000;
    let dim = 4;
    let data: Vec<f32> = (0..(total * dim)).map(|i| i as f32).collect();
    let results = PipelineCore::run(&data, 10, dim, move |chunk| {
        let count = chunk.len() / dim;
        Ok(vec![count as f32; count])
    })
    .unwrap();
    assert_eq!(results.len(), 100);
    let total_distances: usize = results.iter().map(|r| r.distances.len()).sum();
    assert_eq!(total_distances, total);
}

/// 不均匀尾部 chunk（25 vecs chunk_size=10 → 3 chunks: 10+10+5）
#[test]
fn pipeline_handles_uneven_tail() {
    let data: Vec<f32> = (0..25).map(|i| i as f32).collect();
    let results = PipelineCore::run(&data, 10, 1, |chunk| Ok(vec![chunk.len() as f32])).unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].distances, vec![10.0]);
    assert_eq!(results[1].distances, vec![10.0]);
    assert_eq!(results[2].distances, vec![5.0]);
}
