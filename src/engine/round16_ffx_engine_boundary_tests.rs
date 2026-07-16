//! ROUND-16: FFX Engine 模块深度边界值和异常值测试

use crate::execution::ffx_engine::Bitmap;
use std::collections::HashMap;

#[test]
fn test_bitmap_empty_length() {
    let bitmap = Bitmap::new(0);
    assert_eq!(bitmap.len(), 0);
    assert_eq!(bitmap.count(), 0);
}

#[test]
fn test_bitmap_single_element() {
    let bitmap = Bitmap::new(1);
    assert_eq!(bitmap.len(), 1);
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.get(0));
}

#[test]
fn test_bitmap_boundary_index() {
    let bitmap = Bitmap::new(100);
    assert!(bitmap.get(0));
    assert!(bitmap.get(99));
    assert!(!bitmap.get(100));
    assert!(!bitmap.get(usize::MAX));
}

#[test]
fn test_bitmap_oversized() {
    let bitmap = Bitmap::new(1_000_000);
    assert_eq!(bitmap.len(), 1_000_000);
    assert_eq!(bitmap.count(), 1_000_000);
}

#[test]
fn test_bitmap_word_boundary() {
    let bitmap = Bitmap::new(128);
    assert_eq!(bitmap.count(), 128);
    assert!(bitmap.get(63));
    assert!(bitmap.get(64));
    assert!(bitmap.get(127));
}

#[test]
fn test_bitmap_and_operation() {
    let mut bitmap1 = Bitmap::new(100);
    let bitmap2 = Bitmap::new(50);
    bitmap1.and(&bitmap2);
    assert_eq!(bitmap1.count(), 50);
}

#[test]
fn test_bitmap_or_operation() {
    let mut bitmap1 = Bitmap::new_false(100);
    let bitmap2 = Bitmap::new(100);
    bitmap1.or(&bitmap2);
    assert_eq!(bitmap1.count(), 100);
}

#[test]
fn test_batch_evaluate_empty() {
    let rows = vec![];
    let filters = HashMap::new();
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.len(), 0);
}

#[test]
fn test_batch_evaluate_single_match() {
    let rows = vec![HashMap::from([
        ("name".to_string(), serde_json::json!("Alice")),
        ("age".to_string(), serde_json::json!(25)),
    ])];
    let filters = HashMap::from([("age".to_string(), serde_json::json!(25))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_batch_evaluate_field_not_exists() {
    let rows = vec![HashMap::from([
        ("name".to_string(), serde_json::json!("Alice")),
        ("age".to_string(), serde_json::json!(25)),
    ])];
    let filters = HashMap::from([("salary".to_string(), serde_json::json!(50000))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 0);
}

#[test]
fn test_batch_evaluate_null_handling() {
    let rows = vec![
        HashMap::from([("age".to_string(), serde_json::json!(null))]),
        HashMap::from([("age".to_string(), serde_json::json!(25))]),
    ];
    let filters = HashMap::from([("age".to_string(), serde_json::json!(25))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_materialize_all_match() {
    let bitmap = Bitmap::new(3);
    let rows = vec![
        HashMap::from([("id".to_string(), serde_json::json!(1))]),
        HashMap::from([("id".to_string(), serde_json::json!(2))]),
        HashMap::from([("id".to_string(), serde_json::json!(3))]),
    ];
    let result = bitmap.materialize_hashmap_rows(&rows);
    assert_eq!(result.len(), 3);
}

#[test]
fn test_materialize_none_match() {
    let bitmap = Bitmap::new_false(3);
    let rows = vec![HashMap::from([("id".to_string(), serde_json::json!(1))])];
    let result = bitmap.materialize_hashmap_rows(&rows);
    assert_eq!(result.len(), 0);
}

// =============================================================================
// 更多边界值测试
// =============================================================================

#[test]
fn test_bitmap_set_count_accuracy() {
    let mut bitmap = Bitmap::new_false(100);
    bitmap.set(0, true);
    bitmap.set(1, true);
    bitmap.set(2, true);
    bitmap.set(10, true);
    bitmap.set(99, true);
    assert_eq!(bitmap.count(), 5);

    bitmap.set(1, false);
    bitmap.set(10, false);
    assert_eq!(bitmap.count(), 3);
}

#[test]
fn test_bitmap_toggle_bit() {
    let mut bitmap = Bitmap::new(100);
    let original_count = bitmap.count();

    bitmap.set(0, false);
    assert_eq!(bitmap.count(), original_count - 1);

    bitmap.set(0, true);
    assert_eq!(bitmap.count(), original_count);

    bitmap.set(0, true);
    assert_eq!(bitmap.count(), original_count);
}

#[test]
fn test_bitmap_and_empty() {
    let mut bitmap1 = Bitmap::new(100);
    let bitmap2 = Bitmap::new_false(100);
    bitmap1.and(&bitmap2);
    assert_eq!(bitmap1.count(), 0);
}

#[test]
fn test_bitmap_or_different_lengths() {
    let mut bitmap1 = Bitmap::new_false(100);
    let bitmap2 = Bitmap::new(150);
    bitmap1.or(&bitmap2);
    assert_eq!(bitmap1.len(), 150);
    assert_eq!(bitmap1.count(), 150);
}

#[test]
fn test_batch_evaluate_multiple_filters() {
    let rows = vec![
        HashMap::from([
            ("name".to_string(), serde_json::json!("Alice")),
            ("age".to_string(), serde_json::json!(25)),
            ("city".to_string(), serde_json::json!("NYC")),
        ]),
        HashMap::from([
            ("name".to_string(), serde_json::json!("Bob")),
            ("age".to_string(), serde_json::json!(30)),
            ("city".to_string(), serde_json::json!("NYC")),
        ]),
    ];
    let filters = HashMap::from([
        ("age".to_string(), serde_json::json!(25)),
        ("city".to_string(), serde_json::json!("NYC")),
    ]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_batch_evaluate_complex_filter_skipped() {
    let rows = vec![HashMap::from([
        ("name".to_string(), serde_json::json!("Alice")),
        ("age".to_string(), serde_json::json!(25)),
    ])];
    let filters = HashMap::from([("age".to_string(), serde_json::json!({"$gt": 20}))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_batch_evaluate_large_dataset() {
    let rows: Vec<HashMap<String, serde_json::Value>> = (0..10000)
        .map(|i| {
            HashMap::from([
                ("id".to_string(), serde_json::json!(i)),
                ("value".to_string(), serde_json::json!(i % 100)),
            ])
        })
        .collect();
    let filters = HashMap::from([("value".to_string(), serde_json::json!(0))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 100);
}

#[test]
fn test_materialize_partial_match() {
    let mut bitmap = Bitmap::new(5);
    bitmap.set(1, false);
    bitmap.set(3, false);

    let rows: Vec<HashMap<String, serde_json::Value>> = (0..5)
        .map(|i| HashMap::from([("id".to_string(), serde_json::json!(i))]))
        .collect();

    let result = bitmap.materialize_hashmap_rows(&rows);
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].get("id"), Some(&serde_json::json!(0)));
    assert_eq!(result[1].get("id"), Some(&serde_json::json!(2)));
    assert_eq!(result[2].get("id"), Some(&serde_json::json!(4)));
}

#[test]
fn test_bitmap_zero_length_operations() {
    let mut bitmap1 = Bitmap::new(0);
    let bitmap2 = Bitmap::new_false(0);

    bitmap1.and(&bitmap2);
    assert_eq!(bitmap1.count(), 0);

    bitmap1.or(&bitmap2);
    assert_eq!(bitmap1.count(), 0);

    bitmap1.set(0, true);
    assert_eq!(bitmap1.count(), 0);

    assert!(!bitmap1.get(0));
}

#[test]
fn test_bitmap_extreme_indices() {
    let bitmap = Bitmap::new(100);
    assert!(!bitmap.get(usize::MAX));
    assert!(!bitmap.get(usize::MAX - 1));

    let mut bitmap = Bitmap::new(100);
    bitmap.set(usize::MAX, true);
    assert_eq!(bitmap.count(), 100);
}

#[test]
fn test_bitmap_special_characters() {
    let rows = vec![HashMap::from([
        (
            "name".to_string(),
            serde_json::json!("'; DROP TABLE users; --"),
        ),
        ("age".to_string(), serde_json::json!(25)),
    ])];
    let filters = HashMap::from([(
        "name".to_string(),
        serde_json::json!("'; DROP TABLE users; --"),
    )]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_bitmap_unicode_filters() {
    let rows = vec![HashMap::from([
        ("name".to_string(), serde_json::json!("张三")),
        ("age".to_string(), serde_json::json!(25)),
    ])];
    let filters = HashMap::from([("name".to_string(), serde_json::json!("张三"))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_bitmap_number_boundaries() {
    let rows = vec![
        HashMap::from([("value".to_string(), serde_json::json!(i64::MIN))]),
        HashMap::from([("value".to_string(), serde_json::json!(i64::MAX))]),
        HashMap::from([("value".to_string(), serde_json::json!(0))]),
    ];
    let filters = HashMap::from([("value".to_string(), serde_json::json!(i64::MIN))]);
    let bitmap = crate::execution::ffx_engine::batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 1);
}

// =============================================================================
// proptest 不变量测试
// =============================================================================

#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prop_bitmap_and_identity(len in 1usize..=1000) {
            let mut a = Bitmap::new(len);
            let original_count = a.count();
            let true_bitmap = Bitmap::new(len);
            a.and(&true_bitmap);
            prop_assert_eq!(a.count(), original_count);
        }
    }

    proptest! {
        #[test]
        fn prop_bitmap_or_identity(len in 1usize..=1000) {
            let mut a = Bitmap::new(len);
            let original_count = a.count();
            let false_bitmap = Bitmap::new_false(len);
            a.or(&false_bitmap);
            prop_assert_eq!(a.count(), original_count);
        }
    }

    proptest! {
        #[test]
        fn prop_bitmap_and_zero(len in 1usize..=1000) {
            let mut a = Bitmap::new(len);
            let false_bitmap = Bitmap::new_false(len);
            a.and(&false_bitmap);
            prop_assert_eq!(a.count(), 0);
        }
    }

    proptest! {
        #[test]
        fn prop_bitmap_set_toggle(len in 1usize..=1000, idx in 0usize..=1000) {
            prop_assume!(idx < len); // 确保索引在范围内
            let mut bitmap = Bitmap::new_false(len);
            let before = bitmap.get(idx);
            bitmap.set(idx, true);
            let after_set = bitmap.get(idx);
            bitmap.set(idx, false);
            let after_clear = bitmap.get(idx);
            prop_assert!(after_set);
            prop_assert!(!after_clear);
            prop_assert_eq!(after_clear, before);
        }
    }

    proptest! {
        #[test]
        fn prop_bitmap_count_accuracy(len in 1usize..=1000) {
            let bitmap = Bitmap::new(len);
            let count = bitmap.count();
            let manual_count: usize = (0..len).filter(|&i| bitmap.get(i)).count();
            prop_assert_eq!(count, manual_count);
        }
    }

    proptest! {
        #[test]
        fn prop_materialize_preserves_data(len in 1usize..=100) {
            let bitmap = Bitmap::new(len);
            let rows: Vec<HashMap<String, serde_json::Value>> = (0..len)
                .map(|i| HashMap::from([("id".to_string(), serde_json::json!(i))]))
                .collect();
            let result = bitmap.materialize_hashmap_rows(&rows);
            prop_assert_eq!(result.len(), len);
            for (i, row) in result.iter().enumerate() {
                prop_assert_eq!(row.get("id"), Some(&serde_json::json!(i)));
            }
        }
    }

    proptest! {
        #[test]
        fn prop_materialize_filters_correctly(len in 1usize..=100) {
            let mut bitmap = Bitmap::new_false(len);
            for i in (0..len).filter(|&i| i % 3 == 0) {
                bitmap.set(i, true);
            }
            let expected_count = (0..len).filter(|&i| i % 3 == 0).count();
            let rows: Vec<HashMap<String, serde_json::Value>> = (0..len)
                .map(|i| HashMap::from([("id".to_string(), serde_json::json!(i))]))
                .collect();
            let result = bitmap.materialize_hashmap_rows(&rows);
            prop_assert_eq!(result.len(), expected_count);
        }
    }
}
