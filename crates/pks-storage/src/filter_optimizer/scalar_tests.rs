//! filter_optimizer/scalar.rs 补测（0%→全主路径）：evaluate_condition 全算子 + filter_rows

mod scalar_filter_tests {
    use crate::columnar_store::ColumnValue;
    use crate::filter_optimizer::conditions::{FilterCondition, FilterGroup};
    use crate::filter_optimizer::scalar::{evaluate_condition, filter_rows};

    #[test]
    fn eq_matches_and_mismatches() {
        let c = FilterCondition::Eq {
            field: "f".into(),
            value: ColumnValue::I64(5),
        };
        assert!(evaluate_condition(&ColumnValue::I64(5), &c));
        assert!(!evaluate_condition(&ColumnValue::I64(6), &c));
        // 跨数值类型宽松比较（BugHunt-R3 FIX：I64=5 应等于 F64 5.0）
        assert!(evaluate_condition(&ColumnValue::F64(5.0), &c), "数值跨变体相等");
        // Str("5") 可 parse 为数值 5.0 → 宽松相等（as_f64 对 Str 走 parse，
        // 见 column_value.rs:130——"x = 5" 对字符串数字列同样命中）
        assert!(evaluate_condition(&ColumnValue::Str("5".into()), &c), "可解析字符串数字宽松相等");
        // 不可解析字符串 → 严格不等
        assert!(!evaluate_condition(&ColumnValue::Str("abc".into()), &c));
    }

    #[test]
    fn range_operators_matrix() {
        let gt = FilterCondition::Gt { field: "f".into(), value: ColumnValue::I64(10) };
        let gte = FilterCondition::Gte { field: "f".into(), value: ColumnValue::I64(10) };
        let lt = FilterCondition::Lt { field: "f".into(), value: ColumnValue::I64(10) };
        let lte = FilterCondition::Lte { field: "f".into(), value: ColumnValue::I64(10) };

        let v = ColumnValue::I64(10);
        assert!(!evaluate_condition(&v, &gt), "10 > 10 = false");
        assert!(evaluate_condition(&v, &gte), "10 >= 10 = true");
        assert!(!evaluate_condition(&v, &lt));
        assert!(evaluate_condition(&v, &lte));
        let v11 = ColumnValue::I64(11);
        assert!(evaluate_condition(&v11, &gt));
        assert!(!evaluate_condition(&v11, &lt));
    }

    #[test]
    fn between_inclusive() {
        let b = FilterCondition::Between {
            field: "f".into(),
            low: ColumnValue::I64(5),
            high: ColumnValue::I64(10),
        };
        assert!(evaluate_condition(&ColumnValue::I64(5), &b), "含下界");
        assert!(evaluate_condition(&ColumnValue::I64(10), &b), "含上界");
        assert!(evaluate_condition(&ColumnValue::I64(7), &b));
        assert!(!evaluate_condition(&ColumnValue::I64(4), &b));
        assert!(!evaluate_condition(&ColumnValue::I64(11), &b));
    }

    #[test]
    fn contains_substring() {
        let c = FilterCondition::Contains {
            field: "s".into(),
            pattern: "ell".into(),
        };
        assert!(evaluate_condition(&ColumnValue::Str("hello".into()), &c));
        assert!(!evaluate_condition(&ColumnValue::Str("world".into()), &c));
        // 非 Str 值保守 false
        assert!(!evaluate_condition(&ColumnValue::I64(1), &c));
    }

    /// Null 值：算术比较保守 false（SQL 语义 NULL 比较未知）
    #[test]
    fn null_value_conservative() {
        let gt = FilterCondition::Gt { field: "f".into(), value: ColumnValue::I64(0) };
        assert!(!evaluate_condition(&ColumnValue::Null, &gt), "Null 比较应 false");
    }

    /// filter_rows：行过滤下标
    #[test]
    fn filter_rows_indices() {
        let mut g = FilterGroup::new();
        g.conditions.push(FilterCondition::Gt {
            field: "v".into(),
            value: ColumnValue::I64(5),
        });
        let mut r1 = std::collections::HashMap::new();
        r1.insert("v".to_string(), ColumnValue::I64(3));
        let mut r2 = std::collections::HashMap::new();
        r2.insert("v".to_string(), ColumnValue::I64(9));
        let mut r3 = std::collections::HashMap::new();
        r3.insert("v".to_string(), ColumnValue::I64(7));

        let idx = filter_rows(&[r1, r2, r3], &g);
        assert_eq!(idx, vec![1, 2], "只有行 2/3 满足 v>5");
    }
}
