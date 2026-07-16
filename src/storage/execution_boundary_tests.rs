/// Execution 模块边界测试 — 铁律 29 阶段 2 深度加固
///
/// 测试目标：发现 FFX 向量化执行引擎的边界值和异常处理漏洞
/// 覆盖范围：
///   - Bitmap 构造和操作边界
///   - Predicate 评估边界
///   - batch_evaluate 边界情况
///   - 位运算正确性
///   - materialize 操作边界
///
/// 铁律 16/17：集成测试放 tests/，AAA + 精确断言
use crate::execution::{Bitmap, Predicate};
use crate::storage::columnar_store::ColumnValue;
use serde_json::{Value, json};
use std::collections::HashMap;

#[cfg(test)]
mod bitmap_construction_tests {
    use super::*;

    /// 测试：空 Bitmap
    #[test]
    fn test_empty_bitmap() {
        let bitmap = Bitmap::new(0);
        assert_eq!(bitmap.len(), 0);
        assert_eq!(bitmap.count(), 0);
        assert!(bitmap.is_empty());
    }

    /// 测试：单行 Bitmap
    #[test]
    fn test_single_row_bitmap() {
        let bitmap = Bitmap::new(1);
        assert_eq!(bitmap.len(), 1);
        assert_eq!(bitmap.count(), 1);
        assert!(bitmap.is_set(0));
    }

    /// 测试：刚好一个 word 的边界 (64 行)
    #[test]
    fn test_exact_one_word_bitmap() {
        let bitmap = Bitmap::new(64);
        assert_eq!(bitmap.len(), 64);
        assert_eq!(bitmap.count(), 64);
    }

    /// 测试：超过一个 word (65 行)
    #[test]
    fn test_over_one_word_bitmap() {
        let bitmap = Bitmap::new(65);
        assert_eq!(bitmap.len(), 65);
        assert_eq!(bitmap.count(), 65);
    }

    /// 测试：new_false 构造全空 bitmap
    #[test]
    fn test_new_false_bitmap() {
        let bitmap = Bitmap::new_false(100);
        assert_eq!(bitmap.len(), 100);
        assert_eq!(bitmap.count(), 0);
        assert!(!bitmap.is_set(0));
        assert!(!bitmap.is_set(99));
    }

    /// 测试：超大容量 Bitmap
    #[test]
    fn test_large_bitmap() {
        let bitmap = Bitmap::new(10000);
        assert_eq!(bitmap.len(), 10000);
        assert_eq!(bitmap.count(), 10000);
    }

    /// 测试：word 边界值 (63, 64, 65, 127, 128, 129)
    #[test]
    fn test_word_boundary_sizes() {
        let sizes = vec![63, 64, 65, 127, 128, 129, 191, 192, 193];
        for size in sizes {
            let bitmap = Bitmap::new(size);
            assert_eq!(bitmap.len(), size);
            assert_eq!(bitmap.count(), size);
        }
    }

    /// 测试：u64::MAX 行数（极端边界）
    #[test]
    fn test_extremely_large_bitmap() {
        let bitmap = Bitmap::new(100000); // 10万行
        assert_eq!(bitmap.len(), 100000);
        assert_eq!(bitmap.count(), 100000);
    }
}

#[cfg(test)]
mod bitmap_get_set_tests {
    use super::*;

    /// 测试：get/set 基本功能
    #[test]
    fn test_get_set_basic() {
        let mut bitmap = Bitmap::new_false(10);
        assert!(!bitmap.is_set(0));

        bitmap.set(0, true);
        assert!(bitmap.is_set(0));
        assert_eq!(bitmap.count(), 1);

        bitmap.set(0, false);
        assert!(!bitmap.is_set(0));
        assert_eq!(bitmap.count(), 0);
    }

    /// 测试：越界访问安全返回
    #[test]
    fn test_out_of_bounds_access() {
        let bitmap = Bitmap::new(10);
        assert!(!bitmap.get(10)); // 越界
        assert!(!bitmap.get(100)); // 大越界
        assert!(!bitmap.get(usize::MAX)); // 极端越界
    }

    /// 测试：越界设置安全忽略
    #[test]
    fn test_out_of_bounds_set() {
        let mut bitmap = Bitmap::new(10);
        let original_count = bitmap.count();

        // 越界设置应该被安全忽略
        bitmap.set(10, true);
        assert_eq!(bitmap.count(), original_count);

        bitmap.set(100, true);
        assert_eq!(bitmap.count(), original_count);
    }

    /// 测试：跨 word 边界的 bit 访问
    #[test]
    fn test_cross_word_access() {
        let mut bitmap = Bitmap::new_false(128);

        // 设置跨 word 边界的 bit
        bitmap.set(63, true);
        bitmap.set(64, true);
        bitmap.set(65, true);

        assert!(bitmap.is_set(63));
        assert!(bitmap.is_set(64));
        assert!(bitmap.is_set(65));
        assert_eq!(bitmap.count(), 3);
    }

    /// 测试：重复设置相同值不影响 count
    #[test]
    fn test_duplicate_set_same_value() {
        let mut bitmap = Bitmap::new_false(10);

        bitmap.set(0, true);
        bitmap.set(0, true);
        bitmap.set(0, true);
        assert_eq!(bitmap.count(), 1);

        bitmap.set(0, false);
        bitmap.set(0, false);
        assert_eq!(bitmap.count(), 0);
    }

    /// 测试：反转设置的 count 更新
    #[test]
    fn test_toggle_count_updates() {
        let mut bitmap = Bitmap::new_false(10);

        bitmap.set(0, true);
        assert_eq!(bitmap.count(), 1);

        bitmap.set(0, false);
        assert_eq!(bitmap.count(), 0);

        bitmap.set(0, true);
        assert_eq!(bitmap.count(), 1);
    }

    /// 测试：最后一个 word 的 tail masking
    #[test]
    fn test_tail_masking() {
        let bitmap = Bitmap::new(10);
        // 验证所有 10 bits 都被设置为 1
        for i in 0..10 {
            assert!(bitmap.is_set(i));
        }

        let bitmap = Bitmap::new(65);
        // 验证所有 65 bits 都被设置为 1
        for i in 0..65 {
            assert!(bitmap.is_set(i));
        }
    }
}

#[cfg(test)]
mod bitmap_bitwise_operations_tests {
    use super::*;

    /// 测试：AND 操作基本功能
    #[test]
    fn test_and_operation() {
        let mut bitmap1 = Bitmap::new(10);
        let mut bitmap2 = Bitmap::new_false(10);

        bitmap2.set(0, true);
        bitmap2.set(1, true);

        bitmap1.and(&bitmap2);

        // bitmap1 原本全为 1，AND 后只有 bitmap2 为 1 的位保持为 1
        assert!(bitmap1.is_set(0));
        assert!(bitmap1.is_set(1));
        assert!(!bitmap1.is_set(2));
        assert_eq!(bitmap1.count(), 2);
    }

    /// 测试：AND 操作不同长度
    #[test]
    fn test_and_different_lengths() {
        let mut bitmap1 = Bitmap::new(100);
        let bitmap2 = Bitmap::new(50);

        bitmap1.and(&bitmap2);

        // 结果应该被截断到更短的长度
        assert_eq!(bitmap1.len(), 100); // 长度保持不变
        // 但超过 bitmap2.len 的位应该被清零
        for i in 50..100 {
            assert!(!bitmap1.is_set(i));
        }
    }

    /// 测试：AND 空 bitmap
    #[test]
    fn test_and_with_empty() {
        let mut bitmap1 = Bitmap::new(10);
        let bitmap2 = Bitmap::new(0);

        let _original_count = bitmap1.count();
        bitmap1.and(&bitmap2);

        // 空 bitmap AND 后应该全为 0
        assert_eq!(bitmap1.count(), 0);
        assert!(!bitmap1.is_set(0));
    }

    /// 测试：OR 操作基本功能
    #[test]
    fn test_or_operation() {
        let mut bitmap1 = Bitmap::new_false(10);
        let mut bitmap2 = Bitmap::new_false(10);

        bitmap1.set(0, true);
        bitmap1.set(1, true);

        bitmap2.set(1, true);
        bitmap2.set(2, true);

        bitmap1.or(&bitmap2);

        assert!(bitmap1.is_set(0));
        assert!(bitmap1.is_set(1));
        assert!(bitmap1.is_set(2));
        assert_eq!(bitmap1.count(), 3);
    }

    /// 测试：OR 操作不同长度
    #[test]
    fn test_or_different_lengths() {
        let mut bitmap1 = Bitmap::new(50);
        let bitmap2 = Bitmap::new(100);

        bitmap1.or(&bitmap2);

        // 结果应该扩展到更长的长度
        assert_eq!(bitmap1.len(), 100);
        assert_eq!(bitmap1.count(), 100);
    }

    /// 测试：OR 空 bitmap
    #[test]
    fn test_or_with_empty() {
        let mut bitmap1 = Bitmap::new_false(10);
        let bitmap2 = Bitmap::new(0);

        bitmap1.set(0, true);
        let original_count = bitmap1.count();

        bitmap1.or(&bitmap2);

        // 应该保持不变
        assert_eq!(bitmap1.count(), original_count);
        assert!(bitmap1.is_set(0));
    }

    /// 测试：连续 AND/OR 操作
    #[test]
    fn test_chained_operations() {
        let mut bitmap1 = Bitmap::new(20);
        let mut bitmap2 = Bitmap::new_false(20);
        let mut bitmap3 = Bitmap::new_false(20);

        bitmap2.set(0, true);
        bitmap2.set(1, true);
        bitmap2.set(2, true);

        bitmap3.set(2, true);
        bitmap3.set(3, true);
        bitmap3.set(4, true);

        // bitmap1 AND bitmap2 = {0, 1, 2}
        bitmap1.and(&bitmap2);
        assert_eq!(bitmap1.count(), 3);

        // result OR bitmap3 = {0, 1, 2, 3, 4}
        bitmap1.or(&bitmap3);
        assert_eq!(bitmap1.count(), 5);
    }

    /// 测试：自己 AND 自己
    #[test]
    fn test_and_self() {
        let mut bitmap = Bitmap::new(10);
        let _original_count = bitmap.count();

        // Clone to avoid borrow conflict
        let bitmap_clone = bitmap.clone();
        bitmap.and(&bitmap_clone);
        assert_eq!(bitmap.count(), _original_count);
    }

    /// 测试：自己 OR 自己
    #[test]
    fn test_or_self() {
        let mut bitmap = Bitmap::new(10);
        let _original_count = bitmap.count();

        // Clone to avoid borrow conflict
        let bitmap_clone = bitmap.clone();
        bitmap.or(&bitmap_clone);
        assert_eq!(bitmap.count(), _original_count);
    }
}

#[cfg(test)]
mod count_ones_tests {
    use super::*;

    /// 测试：空 bitmap count_ones
    #[test]
    fn test_count_ones_empty() {
        let bitmap = Bitmap::new_false(100);
        assert_eq!(bitmap.count_ones(), 0);
    }

    /// 测试：全 1 bitmap count_ones
    #[test]
    fn test_count_ones_all_set() {
        let bitmap = Bitmap::new(100);
        assert_eq!(bitmap.count_ones(), 100);
    }

    /// 测试：部分设置的 bitmap
    #[test]
    fn test_count_ones_partial() {
        let mut bitmap = Bitmap::new_false(100);
        for i in [0, 1, 2, 63, 64, 65, 99].iter() {
            bitmap.set(*i, true);
        }
        assert_eq!(bitmap.count_ones(), 7);
    }

    /// 测试：tail mask 后的 count_ones
    #[test]
    fn test_count_ones_with_tail_mask() {
        let bitmap = Bitmap::new(10);
        assert_eq!(bitmap.count_ones(), 10);

        let bitmap = Bitmap::new(65);
        assert_eq!(bitmap.count_ones(), 65);
    }
}

#[cfg(test)]
mod materialize_tests {
    use super::*;
    use crate::storage::pks_backend::Row;

    fn create_test_row(id: i64, name: &str, age: i64) -> Row {
        use crate::storage::pks_backend::CompactValue;
        use smallvec::SmallVec;
        use std::sync::Arc;

        Row {
            key: id,
            field_names: Arc::new(vec![
                "id".to_string(),
                "name".to_string(),
                "age".to_string(),
            ]),
            values: SmallVec::from_vec(vec![
                CompactValue::I64(id),
                CompactValue::String(name.to_string()),
                CompactValue::I64(age),
            ]),
        }
    }

    /// 测试：materialize_rows 空输入
    #[test]
    fn test_materialize_empty_rows() {
        let bitmap = Bitmap::new(10);
        let rows: Vec<Row> = vec![];

        let result = bitmap.materialize_rows(rows);
        assert_eq!(result.len(), 0);
    }

    /// 测试：materialize_rows 全部匹配
    #[test]
    fn test_materialize_all_match() {
        let bitmap = Bitmap::new(3);
        let rows = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
            create_test_row(3, "Charlie", 35),
        ];

        let result = bitmap.materialize_rows(rows);
        assert_eq!(result.len(), 3);
    }

    /// 测试：materialize_rows 无匹配
    #[test]
    fn test_materialize_none_match() {
        let bitmap = Bitmap::new_false(3);
        let rows = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
            create_test_row(3, "Charlie", 35),
        ];

        let result = bitmap.materialize_rows(rows);
        assert_eq!(result.len(), 0);
    }

    /// 测试：materialize_rows 部分匹配
    #[test]
    fn test_materialize_partial_match() {
        let mut bitmap = Bitmap::new_false(5);
        bitmap.set(0, true);
        bitmap.set(2, true);
        bitmap.set(4, true);

        let rows: Vec<Row> = vec![
            create_test_row(1, "A", 10),
            create_test_row(2, "B", 20),
            create_test_row(3, "C", 30),
            create_test_row(4, "D", 40),
            create_test_row(5, "E", 50),
        ];

        let result = bitmap.materialize_rows(rows);
        assert_eq!(result.len(), 3);
    }

    /// 测试：materialize_hashmap_rows 基本功能
    #[test]
    fn test_materialize_hashmap_basic() {
        let bitmap = Bitmap::new(3);
        let rows = vec![
            {
                let mut map = HashMap::new();
                map.insert("id".to_string(), json!(1));
                map
            },
            {
                let mut map = HashMap::new();
                map.insert("id".to_string(), json!(2));
                map
            },
            {
                let mut map = HashMap::new();
                map.insert("id".to_string(), json!(3));
                map
            },
        ];

        let result = bitmap.materialize_hashmap_rows(&rows);
        assert_eq!(result.len(), 3);
    }

    /// 测试：materialize_hashmap_rows 空输入
    #[test]
    fn test_materialize_hashmap_empty() {
        let bitmap = Bitmap::new(0);
        let rows: Vec<HashMap<String, Value>> = vec![];

        let result = bitmap.materialize_hashmap_rows(&rows);
        assert_eq!(result.len(), 0);
    }
}

#[cfg(test)]
mod batch_evaluate_tests {
    use super::*;
    use crate::storage::pks_backend::Row;

    fn create_test_row(id: i64, name: &str, age: i64) -> Row {
        use crate::storage::pks_backend::CompactValue;
        use smallvec::SmallVec;
        use std::sync::Arc;

        Row {
            key: id,
            field_names: Arc::new(vec![
                "id".to_string(),
                "name".to_string(),
                "age".to_string(),
            ]),
            values: SmallVec::from_vec(vec![
                CompactValue::I64(id),
                CompactValue::String(name.to_string()),
                CompactValue::I64(age),
            ]),
        }
    }

    /// 测试：空行集
    #[test]
    fn test_batch_evaluate_empty_rows() {
        let rows: Vec<Row> = vec![];
        let filters = HashMap::new();

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        assert_eq!(bitmap.len(), 0);
        assert_eq!(bitmap.count(), 0);
    }

    /// 测试：空过滤器（所有行匹配）
    #[test]
    fn test_batch_evaluate_empty_filters() {
        let rows: Vec<Row> = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
        ];
        let filters = HashMap::new();

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        // 空过滤器应该匹配所有行
        assert_eq!(bitmap.count(), rows.len());
    }

    /// 测试：简单等值过滤
    #[test]
    fn test_batch_evaluate_simple_filter() {
        let rows: Vec<Row> = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
            create_test_row(3, "Alice", 35),
        ];

        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        // 应该只匹配 name="Alice" 的行
        assert_eq!(bitmap.count(), 2);
    }

    /// 测试：字段不存在时的处理
    #[test]
    fn test_batch_evaluate_missing_field() {
        let rows: Vec<Row> = vec![create_test_row(1, "Alice", 25)];

        let mut filters = HashMap::new();
        filters.insert("nonexistent".to_string(), json!("value"));

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        // 字段不存在应该不匹配
        assert_eq!(bitmap.count(), 0);
    }

    /// 测试：复杂过滤器（Object 类型）应该被跳过
    #[test]
    fn test_batch_evaluate_complex_filter_skipped() {
        let rows: Vec<Row> = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
        ];

        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({"$gt": 25}));

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        // 复杂过滤器应该被跳过（视为匹配），所有行都应该匹配
        assert_eq!(bitmap.count(), rows.len());
    }

    /// 测试：多个过滤条件（AND 逻辑）
    #[test]
    fn test_batch_evaluate_multiple_filters() {
        let rows: Vec<Row> = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
            create_test_row(3, "Alice", 35),
        ];

        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));
        filters.insert("age".to_string(), json!(25));

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        // 应该只匹配 name="Alice" AND age=25 的行
        assert_eq!(bitmap.count(), 1);
    }

    /// 测试：null 值过滤
    #[test]
    fn test_batch_evaluate_null_filter() {
        let rows: Vec<Row> = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
        ];

        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!(null));

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        // null 值过滤应该不匹配任何行
        assert_eq!(bitmap.count(), 0);
    }

    /// 测试：数字类型过滤
    #[test]
    fn test_batch_evaluate_numeric_filter() {
        let rows: Vec<Row> = vec![
            create_test_row(1, "Alice", 25),
            create_test_row(2, "Bob", 30),
            create_test_row(3, "Charlie", 35),
        ];

        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!(30));

        let bitmap = crate::execution::batch_evaluate(&rows, &filters);
        assert_eq!(bitmap.count(), 1);
    }

    /// 测试：batch_evaluate_hashmap 基本功能
    #[test]
    fn test_batch_evaluate_hashmap_basic() {
        let rows = vec![
            {
                let mut map = HashMap::new();
                map.insert("name".to_string(), json!("Alice"));
                map.insert("age".to_string(), json!(25));
                map
            },
            {
                let mut map = HashMap::new();
                map.insert("name".to_string(), json!("Bob"));
                map.insert("age".to_string(), json!(30));
                map
            },
        ];

        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Alice"));

        let bitmap = crate::execution::batch_evaluate_hashmap(&rows, &filters);
        assert_eq!(bitmap.count(), 1);
    }

    /// 测试：batch_evaluate_hashmap 空输入
    #[test]
    fn test_batch_evaluate_hashmap_empty() {
        let rows: Vec<HashMap<String, Value>> = vec![];
        let filters = HashMap::new();

        let bitmap = crate::execution::batch_evaluate_hashmap(&rows, &filters);
        assert_eq!(bitmap.len(), 0);
    }

    /// 测试：batch_evaluate_hashmap 复杂过滤器跳过
    #[test]
    fn test_batch_evaluate_hashmap_complex_skipped() {
        let rows = vec![{
            let mut map = HashMap::new();
            map.insert("age".to_string(), json!(25));
            map
        }];

        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({"$gt": 20}));

        let bitmap = crate::execution::batch_evaluate_hashmap(&rows, &filters);
        // 复杂过滤器应该被跳过（视为匹配）
        assert_eq!(bitmap.count(), 1);
    }
}

#[cfg(test)]
mod predicate_tests {
    use super::*;

    /// 测试：Eq 谓词构造
    #[test]
    fn test_predicate_eq() {
        let pred = Predicate::Eq("age".to_string(), ColumnValue::Int64(25));
        match pred {
            Predicate::Eq(field, value) => {
                assert_eq!(field, "age");
                assert!(matches!(value, ColumnValue::Int64(25)));
            }
            _ => panic!("Wrong predicate type"),
        }
    }

    /// 测试：And 谓词构造
    #[test]
    fn test_predicate_and() {
        let pred = Predicate::And(vec![
            Predicate::Eq("age".to_string(), ColumnValue::Int64(25)),
            Predicate::Eq("name".to_string(), ColumnValue::String("Alice".to_string())),
        ]);
        match pred {
            Predicate::And(preds) => {
                assert_eq!(preds.len(), 2);
            }
            _ => panic!("Wrong predicate type"),
        }
    }

    /// 测试：IsNull 谓词
    #[test]
    fn test_predicate_is_null() {
        let pred = Predicate::IsNull("name".to_string());
        match pred {
            Predicate::IsNull(field) => {
                assert_eq!(field, "name");
            }
            _ => panic!("Wrong predicate type"),
        }
    }

    /// 测试：IsNotNull 谓词
    #[test]
    fn test_predicate_is_not_null() {
        let pred = Predicate::IsNotNull("name".to_string());
        match pred {
            Predicate::IsNotNull(field) => {
                assert_eq!(field, "name");
            }
            _ => panic!("Wrong predicate type"),
        }
    }

    /// 测试：所有比较运算符
    #[test]
    fn test_all_comparison_operators() {
        let predicates = vec![
            Predicate::Eq("field".to_string(), ColumnValue::Int64(1)),
            Predicate::Neq("field".to_string(), ColumnValue::Int64(1)),
            Predicate::Gt("field".to_string(), ColumnValue::Int64(1)),
            Predicate::Gte("field".to_string(), ColumnValue::Int64(1)),
            Predicate::Lt("field".to_string(), ColumnValue::Int64(1)),
            Predicate::Lte("field".to_string(), ColumnValue::Int64(1)),
        ];

        // 验证所有谓词都能正确构造
        assert_eq!(predicates.len(), 6);
    }

    /// 测试：嵌套 And/Or 谓词
    #[test]
    fn test_nested_predicates() {
        let pred = Predicate::And(vec![
            Predicate::Or(vec![
                Predicate::Eq("a".to_string(), ColumnValue::Int64(1)),
                Predicate::Eq("b".to_string(), ColumnValue::Int64(2)),
            ]),
            Predicate::Eq("c".to_string(), ColumnValue::Int64(3)),
        ]);

        match pred {
            Predicate::And(preds) => {
                assert_eq!(preds.len(), 2);
                match &preds[0] {
                    Predicate::Or(inner) => assert_eq!(inner.len(), 2),
                    _ => panic!("Expected Or predicate"),
                }
            }
            _ => panic!("Expected And predicate"),
        }
    }
}

#[cfg(test)]
mod edge_case_tests {
    use super::*;

    /// 测试：全 0 word 边界
    #[test]
    fn test_all_zero_word() {
        let bitmap = Bitmap::new_false(64);
        // 验证所有位都是 0
        assert_eq!(bitmap.count(), 0);
        for i in 0..64 {
            assert!(!bitmap.is_set(i));
        }
    }

    /// 测试：全 1 word 边界
    #[test]
    fn test_all_one_word() {
        let bitmap = Bitmap::new(64);
        // 验证所有位都是 1
        assert_eq!(bitmap.count(), 64);
        for i in 0..64 {
            assert!(bitmap.is_set(i));
        }
    }

    /// 测试：交替模式
    #[test]
    fn test_alternating_pattern() {
        let mut bitmap = Bitmap::new_false(10);
        for i in 0..10 {
            bitmap.set(i, i % 2 == 0);
        }

        assert_eq!(bitmap.count(), 5);
        for i in 0..10 {
            assert_eq!(bitmap.is_set(i), i % 2 == 0);
        }
    }

    /// 测试：单 bit 设置
    #[test]
    fn test_single_bit_set() {
        let mut bitmap = Bitmap::new_false(1000);

        for i in [0, 1, 63, 64, 65, 999].iter() {
            bitmap.set(*i, true);
        }

        assert_eq!(bitmap.count(), 6);
        for i in [0, 1, 63, 64, 65, 999].iter() {
            assert!(bitmap.is_set(*i));
        }
    }

    /// 测试：usize::MAX 作为索引
    #[test]
    fn test_usize_max_index() {
        let bitmap = Bitmap::new(10);
        // 应该安全返回 false，不 panic
        assert!(!bitmap.get(usize::MAX));
        assert!(!bitmap.is_set(usize::MAX));
    }

    /// 测试：大量行的 count 性能边界
    #[test]
    fn test_large_count_performance() {
        let bitmap = Bitmap::new(100000);
        let count = bitmap.count();
        assert_eq!(count, 100000);

        let count_ones = bitmap.count_ones();
        assert_eq!(count_ones, 100000);
    }

    /// 测试：连续设置所有位
    #[test]
    fn test_set_all_bits_sequentially() {
        let mut bitmap = Bitmap::new_false(100);
        for i in 0..100 {
            bitmap.set(i, true);
        }
        assert_eq!(bitmap.count(), 100);
        for i in 0..100 {
            assert!(bitmap.is_set(i));
        }
    }

    /// 测试：反转所有位
    #[test]
    fn test_invert_all_bits() {
        let mut bitmap = Bitmap::new(100);
        for i in 0..100 {
            bitmap.set(i, false);
        }
        assert_eq!(bitmap.count(), 0);

        for i in 0..100 {
            bitmap.set(i, true);
        }
        assert_eq!(bitmap.count(), 100);
    }
}
