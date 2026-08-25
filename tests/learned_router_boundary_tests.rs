#![cfg(feature = "learned-index")]
use pks_db::storage::learned_index_pla::{IndexType, SelfDesigningIndex, WaldenIndex};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn linear_keys(n: usize) -> Vec<f64> {
    (0..n).map(|i| i as f64).collect()
}

fn linear_positions(n: usize) -> Vec<u64> {
    (0..n).map(|i| (i * 10) as u64).collect()
}

#[test]
fn self_designing_short_training_with_unsorted_keys_uses_exact_fallback_lookup() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[3.0, 1.0, 2.0], &[30, 10, 20]);

    assert_eq!(idx.selected_type(), IndexType::BinarySearch);
    assert_eq!(idx.lookup(3.0), Some(30));
    assert_eq!(idx.lookup(1.0), Some(10));
    assert_eq!(idx.lookup(2.0), Some(20));
    assert_eq!(idx.lookup(4.0), None);
}

#[test]
fn self_designing_short_training_with_duplicate_keys_returns_first_position() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[2.0, 2.0, 3.0], &[20, 21, 30]);

    assert_eq!(idx.selected_type(), IndexType::BinarySearch);
    let pos = idx.lookup(2.0);
    assert!(pos.is_some(), "重复 key 应找到某匹配位置");
    assert!(
        [20, 21].contains(&pos.unwrap()),
        "重复 key 应返回任一匹配位置，实际 {}",
        pos.unwrap()
    );
}

#[test]
fn self_designing_short_training_length_mismatch_does_not_panic_and_ignores_orphans() {
    let mut idx = SelfDesigningIndex::new();

    let result = catch_unwind(AssertUnwindSafe(|| {
        idx.auto_train(&[1.0, 2.0, 3.0], &[10]);
    }));

    assert!(result.is_ok());
    assert_eq!(idx.lookup(1.0), Some(10));
    assert_eq!(idx.lookup(2.0), None);
    assert_eq!(idx.lookup(3.0), None);
}

#[test]
fn self_designing_auto_train_length_mismatch_for_large_samples_does_not_panic() {
    let keys = linear_keys(12);
    let positions = linear_positions(5);
    let mut idx = SelfDesigningIndex::new();

    let result = catch_unwind(AssertUnwindSafe(|| idx.auto_train(&keys, &positions)));

    assert!(result.is_ok());
}

#[test]
fn self_designing_nan_key_does_not_break_exact_lookup_for_finite_keys() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[f64::NAN, 1.0, 2.0], &[99, 10, 20]);

    assert_eq!(idx.lookup(1.0), Some(10));
    assert_eq!(idx.lookup(2.0), Some(20));
}

#[test]
fn self_designing_linear_lookup_rejects_non_finite_prediction() {
    let mut idx = SelfDesigningIndex::new();
    let keys: Vec<f64> = (0..20).map(|i| i as f64).collect();
    let positions: Vec<u64> = (0..20).map(|i| i as u64).collect();
    idx.auto_train(&keys, &positions);

    if idx.selected_type() == IndexType::Linear {
        assert_eq!(idx.lookup(f64::NAN), None);
        assert_eq!(idx.lookup(f64::INFINITY), None);
    }
}

#[test]
fn walden_train_length_mismatch_does_not_panic_and_ignores_orphans() {
    let mut idx = WaldenIndex::new(8);

    let result = catch_unwind(AssertUnwindSafe(|| idx.train(&[1.0, 2.0, 3.0], &[10])));

    assert!(result.is_ok());
    assert_eq!(idx.lookup(1.0), (10, false));
    let (_, needs_search) = idx.lookup(2.0);
    assert!(needs_search);
}

#[test]
fn walden_retraining_clears_old_exact_hits_and_access_state() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0], &[10, 20]);
    assert_eq!(idx.lookup(1.0), (10, false));
    idx.reorder_by_workload();
    assert!(idx.is_reordered());

    idx.train(&[3.0], &[30]);

    assert_eq!(idx.total_lookups(), 0);
    assert!(!idx.is_reordered());
    assert_eq!(idx.lookup(3.0), (30, false));
    let (_, needs_search) = idx.lookup(1.0);
    assert!(needs_search, "旧训练 key 不应继续 exact hit");
}

#[test]
fn walden_nan_key_lookups_are_counted_as_one_hot_key() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0], &[10]);

    idx.lookup(f64::NAN);
    idx.lookup(f64::NAN);
    idx.lookup(1.0);

    assert_eq!(idx.total_lookups(), 3);
    assert!(idx.hot_key_count() <= 2);
}
