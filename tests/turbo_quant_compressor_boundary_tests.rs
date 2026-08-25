use pks_db::storage::vector::turbo_quant::compressor::MultiVectorCompressor;
use proptest::prelude::*;
use rstest::rstest;

fn make_trained_compressor() -> MultiVectorCompressor {
    let mut c = MultiVectorCompressor::new();
    c.train(&[vec![1.0, 0.0], vec![0.0, 1.0]]);
    c
}

#[test]
fn compressor_new_untrained() {
    let c = MultiVectorCompressor::new();
    let result = c.compress(&[vec![1.0, 2.0]]);
    assert_eq!(result[0].0, 0);
}

#[test]
fn compressor_train_empty() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[]);
    let result = c.compress(&[vec![1.0, 2.0]]);
    assert_eq!(result[0].0, 0);
}

#[test]
fn compressor_compress_empty() {
    let c = make_trained_compressor();
    let result = c.compress(&[]);
    assert!(result.is_empty());
}

#[test]
fn compressor_train_single_vector() {
    let mut c = MultiVectorCompressor::new();
    c.train(&[vec![1.0, 2.0, 3.0]]);
    let result = c.compress(&[vec![1.0, 2.0, 3.0]]);
    assert!(result[0].0 < 256);
}

#[test]
fn compressor_compress_sorted_by_importance() {
    let c = make_trained_compressor();
    let result = c.compress(&[vec![1.0, 0.0], vec![0.0, 1.0], vec![0.5, 0.5]]);
    for i in 1..result.len() {
        assert!(result[i - 1].1 >= result[i].1);
    }
}

#[rstest]
#[case(1)]
#[case(5)]
#[case(50)]
fn compressor_compress_various_sizes(#[case] n: usize) {
    let c = make_trained_compressor();
    let patches: Vec<Vec<f32>> = (0..n).map(|_| vec![1.0, 0.0]).collect();
    let result = c.compress(&patches);
    assert!(result.len() <= n);
}

proptest! {
    #[test]
    fn proptest_compress_output_le_input(n in 1usize..50) {
        let c = make_trained_compressor();
        let patches: Vec<Vec<f32>> = (0..n).map(|_| vec![1.0, 0.0]).collect();
        let result = c.compress(&patches);
        prop_assert!(result.len() <= patches.len());
    }

    #[test]
    fn proptest_untrained_returns_original_indices(n in 1usize..50) {
        let c = MultiVectorCompressor::new();
        let patches: Vec<Vec<f32>> = (0..n).map(|_| vec![1.0, 2.0]).collect();
        let result = c.compress(&patches);
        prop_assert_eq!(result.len(), n);
        for (i, (idx, _)) in result.iter().enumerate() {
            prop_assert_eq!(*idx, i);
        }
    }
}
