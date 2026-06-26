//! TurboQuant 量化器 + HPC-ColPali 压缩器 + GustANN 调度器集成测试
//! （铁律 16 合规：从 src/storage/vector/turbo_quant/scheduler.rs 迁移至 tests/）

use pks_db::storage::vector::turbo_quant::compressor::MultiVectorCompressor;
use pks_db::storage::vector::turbo_quant::quantizer::TurboQuantizer;
// GustAnnScheduler 通过 turbo_quant 顶层 re-export 暴露（scheduler 本身是私有 mod）
use pks_db::storage::vector::turbo_quant::GustAnnScheduler;

/// 验证 TurboQuant 量化/反量化往返：8 维向量重建误差应可控
#[test]
fn turbo_quant_quantize_dequantize() {
    // Arrange — 8 维测试向量
    let tq = TurboQuantizer::new(8);
    let vector = vec![1.0, 0.5, -0.3, 0.8, -0.1, 0.9, 0.2, -0.7];

    // Act — 量化后重建
    let (codes, norm) = tq.quantize(&vector);
    let reconstructed = tq.dequantize(&codes, norm);

    // Assert — 范数非零、码本长度匹配、重建误差可控
    assert!(norm > 0.0, "量化范数应为正");
    assert_eq!(codes.len(), 8, "码字长度应等于维度");
    assert_eq!(reconstructed.len(), 8, "重建向量长度应等于维度");
    let error: f32 = vector
        .iter()
        .zip(reconstructed.iter())
        .map(|(a, b)| (a - b).abs())
        .sum();
    assert!(error < 5.0, "量化误差过大: {}", error);
}

/// 验证 HPC-ColPali 多向量压缩器：训练 → 压缩后 patch 数不增加
#[test]
fn multi_vector_compressor_train_compress() {
    // Arrange — 20 个 4 维 patch
    let mut comp = MultiVectorCompressor::new();
    let patches: Vec<Vec<f32>> = (0..20).map(|i| vec![i as f32 * 0.1; 4]).collect();

    // Act — 训练码本后压缩
    comp.train(&patches);
    let compressed = comp.compress(&patches);

    // Assert — 剪枝后数量不超过原始数量
    assert!(
        compressed.len() <= patches.len(),
        "压缩后 patch 数应 ≤ 原始数量"
    );
}

/// 验证 GustANN 调度器：100 次调度后负载数应正确，所有分区索引合法
#[test]
fn gustann_scheduler_load_balance() {
    // Arrange — 4 分区、批大小 64
    let mut scheduler = GustAnnScheduler::new(4, 64);

    // Act — 连续调度 100 次
    for _ in 0..100 {
        let partition = scheduler.schedule();
        assert!(partition < 4, "分区索引越界: {}", partition);
    }

    // Assert — 累计调度次数 = 100，平均负载 > 0
    let (avg, total) = scheduler.load_balance_stats();
    assert_eq!(total, 100, "累计调度次数应为 100");
    assert!(avg > 0.0, "平均负载应为正");
}
