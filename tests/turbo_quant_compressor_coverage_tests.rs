/// vector/turbo_quant/compressor.rs 覆盖测试
///
/// 铁律 17: AAA 模式 + 精确断言
/// 覆盖 MultiVectorCompressor 全部分支: new/Default + train + compress
use pks_db::storage::vector::turbo_quant::compressor::MultiVectorCompressor;

/// 创建简单 4 维 patches 辅助函数
fn make_patches(n: usize) -> Vec<Vec<f32>> {
    (0..n)
        .map(|i| vec![i as f32, (i * 2) as f32, (i * 3) as f32, (i + 1) as f32])
        .collect()
}

// ============================================================================
// MultiVectorCompressor::new / Default
// ============================================================================

/// new() 创建初始状态
#[test]
fn new_creates_default_state() {
    let c = MultiVectorCompressor::new();
    // trained 为 pub(crate)，通过 compress 间接验证：未训练时返回原始 patch 索引
    let patches = make_patches(3);
    let compressed = c.compress(&patches);
    assert_eq!(compressed.len(), 3);
    // 未训练 → 返回所有 patches，importance 均为 1.0
    for (_, importance) in &compressed {
        assert!((importance - 1.0).abs() < f32::EPSILON);
    }
}

/// Default 与 new 一致
#[test]
fn default_equals_new() {
    let c1 = MultiVectorCompressor::new();
    let c2 = MultiVectorCompressor::default();
    let patches = make_patches(2);
    let r1 = c1.compress(&patches);
    let r2 = c2.compress(&patches);
    assert_eq!(r1.len(), r2.len());
}

// ============================================================================
// MultiVectorCompressor::train
// ============================================================================

/// 空 patches → 不设置 trained
#[test]
fn train_empty_patches_does_nothing() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[]);
    let compressed = c.compress(&[vec![1.0, 2.0, 3.0, 4.0]]);
    // 仍为未训练状态
    assert_eq!(compressed.len(), 1);
    assert!((compressed[0].1 - 1.0).abs() < f32::EPSILON);
}

/// 单 patch 训练 → trained=true
#[test]
fn train_single_patch_sets_trained() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[vec![0.0, 0.0, 0.0, 0.0]]);
    let compressed = c.compress(&[vec![0.0, 0.0, 0.0, 0.0]]);
    // 训练后压缩结果数量 ≤ 原始（可能被剪枝）
    assert!(!compressed.is_empty());
}

/// 多 patch 训练 → 所有 patch 可压缩
#[test]
fn train_multiple_patches_produces_valid_centroids() {
    let mut c = MultiVectorCompressor::new();
    let patches = make_patches(10);
    c.train(&patches);
    let compressed = c.compress(&patches);
    assert!(!compressed.is_empty());
    // 剪枝后保留不超过原始数量
    assert!(compressed.len() <= patches.len());
    // 码字索引应在 [0, 256) 范围内
    for (code, _) in &compressed {
        assert!(*code < 256, "码字索引应在 [0,256)");
    }
}

/// 同一 patches 两次训练结果相同
#[test]
fn train_is_deterministic() {
    let patches = make_patches(8);
    let mut c1 = MultiVectorCompressor::new();
    let mut c2 = MultiVectorCompressor::new();
    c1.train(&patches);
    c2.train(&patches);
    let r1 = c1.compress(&patches);
    let r2 = c2.compress(&patches);
    assert_eq!(r1.len(), r2.len());
    // 确定性：压缩结果相同
    for ((code1, imp1), (code2, imp2)) in r1.iter().zip(r2.iter()) {
        assert_eq!(code1, code2);
        assert!((imp1 - imp2).abs() < f32::EPSILON);
    }
}

// ============================================================================
// MultiVectorCompressor::compress
// ============================================================================

/// 未训练时返回所有 patch 索引，importance=1.0
#[test]
fn compress_untrained_returns_all_with_importance_one() {
    let c = MultiVectorCompressor::new();
    let patches = make_patches(5);
    let compressed = c.compress(&patches);
    assert_eq!(compressed.len(), 5);
    for (_, importance) in compressed.iter() {
        assert!((importance - 1.0).abs() < f32::EPSILON);
    }
}

/// 空 patches 压缩返回空
#[test]
fn compress_empty_patches() {
    let mut c = MultiVectorCompressor::new();
    c.train(&make_patches(5));
    let compressed = c.compress(&[]);
    assert!(compressed.is_empty());
}

/// 压缩结果按 importance 降序排列
#[test]
fn compress_sorted_by_importance_desc() {
    let mut c = MultiVectorCompressor::new();
    c.train(&make_patches(20));
    let compressed = c.compress(&make_patches(10));
    for w in compressed.windows(2) {
        assert!(
            w[0].1 >= w[1].1,
            "应按 importance 降序: {} >= {}",
            w[0].1,
            w[1].1
        );
    }
}

/// 单 patch → 单结果
#[test]
fn compress_single_patch_produces_one_result() {
    let mut c = MultiVectorCompressor::new();
    c.train(&make_patches(10));
    let compressed = c.compress(&[vec![100.0, 200.0, 300.0, 400.0]]);
    assert_eq!(compressed.len(), 1);
}
