use super::*;

#[test]
fn test_turbo_quant() {
    let tq = super::super::quantizer::TurboQuantizer::new(8);
    let vector = vec![1.0, 0.5, -0.3, 0.8, -0.1, 0.9, 0.2, -0.7];
    let (codes, norm) = tq.quantize(&vector);
    assert!(norm > 0.0);
    assert_eq!(codes.len(), 8);
    let reconstructed = tq.dequantize(&codes, norm);
    assert_eq!(reconstructed.len(), 8);
    let error: f32 = vector
        .iter()
        .zip(reconstructed.iter())
        .map(|(a, b)| (a - b).abs())
        .sum();
    assert!(error < 5.0, "量化误差过大: {}", error);
}

#[test]
fn test_multi_vector_compress() {
    let mut comp = super::super::compressor::MultiVectorCompressor::new();
    let patches: Vec<Vec<f32>> = (0..20).map(|i| vec![i as f32 * 0.1; 4]).collect();
    comp.train(&patches);
    let compressed = comp.compress(&patches);
    assert!(compressed.len() <= patches.len());
}

#[test]
fn test_gustann_schedule() {
    let mut scheduler = GustAnnScheduler::new(4, 64);
    for _ in 0..100 {
        let partition = scheduler.schedule();
        assert!(partition < 4);
    }
    let (avg, total) = scheduler.load_balance_stats();
    assert_eq!(total, 100);
    assert!(avg > 0.0);
}
