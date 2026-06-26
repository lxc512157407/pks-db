//! block scalar filter 覆盖率驱动集成测试
//!
//! 覆盖目标：`src/storage/filter_optimizer/scalar.rs`
//!   - `evaluate_condition(&ColumnValue, &FilterCondition) -> bool`
//!   - `filter_rows(&[HashMap<String, ColumnValue>], &FilterGroup) -> Vec<usize>`
//!
//! 维度：正常路径 / 边界值（含端点）/ 错误路径（非数值、字段缺失、空条件）/ 跨类型比较 / proptest 不变量。
//! 对标铁律 16（测试分离：public API 集成测试放 tests/）+ 铁律 17（AAA + 精确断言 + 行为命名）。
//!
//! 关键语义（来自 `ColumnValue`）：
//!   - `as_f64()` 同时转换 `Int64` 与 `Float64`；`String/Bool/Null` 返回 `None`。
//!   - `Eq` 用 derive(PartialEq)：跨变体（如 Int64 vs Float64）判不相等。

use std::collections::HashMap;

use proptest::prelude::*;

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::filter_optimizer::{
    FilterCondition, FilterGroup, evaluate_condition, filter_rows,
};

/// 构造单条件 FilterGroup（field 固定，便于复用）
fn group_of(cond: FilterCondition) -> FilterGroup {
    FilterGroup {
        conditions: vec![cond],
    }
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Eq（derive PartialEq，跨变体判不等）
// ════════════════════════════════════════════════════════════════

/// 等值：相同 Int64 返回 true
#[test]
fn evaluate_eq_true_on_equal_int64() {
    let value = ColumnValue::Int64(42);
    let cond = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(evaluate_condition(&value, &cond), "Int64(42) == Int64(42)");
}

/// 等值：不同值返回 false
#[test]
fn evaluate_eq_false_on_unequal_value() {
    let value = ColumnValue::Int64(42);
    let cond = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::Int64(43),
    };

    assert!(!evaluate_condition(&value, &cond));
}

/// 等值：跨变体（Int64 vs Float64 同值）判不相等（derive PartialEq 语义）
#[test]
fn evaluate_eq_false_across_variants() {
    let value = ColumnValue::Int64(42);
    let cond = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::Float64(42.0),
    };

    // Int64(42) 与 Float64(42.0) 是不同枚举变体 → PartialEq 判不等
    assert!(!evaluate_condition(&value, &cond), "跨变体不应判相等");
}

/// 等值：String / Bool / Null 同值相等
#[test]
fn evaluate_eq_true_on_string_bool_null() {
    assert!(evaluate_condition(
        &ColumnValue::String("alice".into()),
        &FilterCondition::Eq {
            field: "x".into(),
            value: ColumnValue::String("alice".into()),
        },
    ));
    assert!(evaluate_condition(
        &ColumnValue::Bool(true),
        &FilterCondition::Eq {
            field: "x".into(),
            value: ColumnValue::Bool(true),
        },
    ));
    assert!(evaluate_condition(
        &ColumnValue::Null,
        &FilterCondition::Eq {
            field: "x".into(),
            value: ColumnValue::Null,
        },
    ));
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Gt（严格大于）
// ════════════════════════════════════════════════════════════════

/// Gt：严格大于返回 true
#[test]
fn evaluate_gt_true_when_strictly_greater() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Int64(40),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(50), &cond));
}

/// Gt：相等返回 false（严格大于不含等号）
#[test]
fn evaluate_gt_false_when_equal() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(42), &cond));
}

/// Gt：跨类型 Int64 > Float64 比较（as_f64 双向转换）
#[test]
fn evaluate_gt_cross_type_int_greater_than_float() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Float64(40.5),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(50), &cond));
}

/// Gt：被测值为非数值（String）→ as_f64 None → false
#[test]
fn evaluate_gt_false_when_value_non_numeric() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Int64(40),
    };

    assert!(!evaluate_condition(
        &ColumnValue::String("big".into()),
        &cond
    ));
}

/// Gt：阈值为非数值 → target.as_f64 None → false
#[test]
fn evaluate_gt_false_when_target_non_numeric() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::String("big".into()),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(50), &cond));
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Gte（大于等于；in-src 测试未覆盖）
// ════════════════════════════════════════════════════════════════

/// Gte：相等返回 true（含等号，区别于 Gt）
#[test]
fn evaluate_gte_true_when_equal() {
    let cond = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(
        evaluate_condition(&ColumnValue::Int64(42), &cond),
        "Gte 含等号"
    );
}

/// Gte：严格大于返回 true
#[test]
fn evaluate_gte_true_when_strictly_greater() {
    let cond = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(50), &cond));
}

/// Gte：小于返回 false
#[test]
fn evaluate_gte_false_when_smaller() {
    let cond = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(30), &cond));
}

/// Gte：非数值（Bool）→ as_f64 None → false
#[test]
fn evaluate_gte_false_when_non_numeric() {
    let cond = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(!evaluate_condition(&ColumnValue::Bool(false), &cond));
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Lt（严格小于）
// ════════════════════════════════════════════════════════════════

/// Lt：严格小于返回 true
#[test]
fn evaluate_lt_true_when_strictly_less() {
    let cond = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Int64(50),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(30), &cond));
}

/// Lt：相等返回 false
#[test]
fn evaluate_lt_false_when_equal() {
    let cond = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(42), &cond));
}

/// Lt：非数值 → false
#[test]
fn evaluate_lt_false_when_non_numeric() {
    let cond = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Int64(50),
    };

    assert!(!evaluate_condition(&ColumnValue::Null, &cond));
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Lte（小于等于；in-src 测试未覆盖）
// ════════════════════════════════════════════════════════════════

/// Lte：相等返回 true（含等号）
#[test]
fn evaluate_lte_true_when_equal() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(42), &cond));
}

/// Lte：严格小于返回 true
#[test]
fn evaluate_lte_true_when_strictly_less() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(30), &cond));
}

/// Lte：大于返回 false
#[test]
fn evaluate_lte_false_when_greater() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(50), &cond));
}

/// Lte：非数值（String）→ false
#[test]
fn evaluate_lte_false_when_non_numeric() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Int64(42),
    };

    assert!(!evaluate_condition(&ColumnValue::String("x".into()), &cond));
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Between（闭区间 [low, high]）
// ════════════════════════════════════════════════════════════════

/// Between：等于下界（含 low）返回 true
#[test]
fn evaluate_between_true_at_low_boundary() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Int64(50),
    };

    assert!(
        evaluate_condition(&ColumnValue::Int64(40), &cond),
        "闭区间含下界"
    );
}

/// Between：等于上界（含 high）返回 true
#[test]
fn evaluate_between_true_at_high_boundary() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Int64(50),
    };

    assert!(
        evaluate_condition(&ColumnValue::Int64(50), &cond),
        "闭区间含上界"
    );
}

/// Between：严格在区间内返回 true
#[test]
fn evaluate_between_true_strictly_inside() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Int64(50),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(45), &cond));
}

/// Between：低于下界返回 false
#[test]
fn evaluate_between_false_below_low() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Int64(50),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(39), &cond));
}

/// Between：高于上界返回 false
#[test]
fn evaluate_between_false_above_high() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Int64(50),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(51), &cond));
}

/// Between：跨类型 Int64 值 vs Float64 区间（as_f64 双向转换）
#[test]
fn evaluate_between_cross_type_int_in_float_range() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Float64(40.0),
        high: ColumnValue::Float64(50.0),
    };

    assert!(evaluate_condition(&ColumnValue::Int64(45), &cond));
}

/// Between：被测值非数值 → value.as_f64 None → false
#[test]
fn evaluate_between_false_when_value_non_numeric() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Int64(50),
    };

    assert!(!evaluate_condition(
        &ColumnValue::String("45".into()),
        &cond
    ));
}

/// Between：下界非数值 → low.as_f64 None → false
#[test]
fn evaluate_between_false_when_low_non_numeric() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::String("40".into()),
        high: ColumnValue::Int64(50),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(45), &cond));
}

/// Between：上界非数值 → high.as_f64 None → false
#[test]
fn evaluate_between_false_when_high_non_numeric() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(40),
        high: ColumnValue::Bool(true),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(45), &cond));
}

// ════════════════════════════════════════════════════════════════
// evaluate_condition — Contains（子串匹配）
// ════════════════════════════════════════════════════════════════

/// Contains：含子串返回 true
#[test]
fn evaluate_contains_true_when_substring_present() {
    let cond = FilterCondition::Contains {
        field: "x".into(),
        pattern: "world".into(),
    };

    assert!(evaluate_condition(
        &ColumnValue::String("hello world".into()),
        &cond
    ));
}

/// Contains：不含子串返回 false
#[test]
fn evaluate_contains_false_when_substring_absent() {
    let cond = FilterCondition::Contains {
        field: "x".into(),
        pattern: "xyz".into(),
    };

    assert!(!evaluate_condition(
        &ColumnValue::String("hello world".into()),
        &cond
    ));
}

/// Contains：空模式匹配任意字符串（std str::contains("") == true）
#[test]
fn evaluate_contains_empty_pattern_matches_any_string() {
    let cond = FilterCondition::Contains {
        field: "x".into(),
        pattern: String::new(),
    };

    assert!(evaluate_condition(
        &ColumnValue::String("anything".into()),
        &cond
    ));
}

/// Contains：非字符串值（Int64）→ as_str None → false
#[test]
fn evaluate_contains_false_when_value_non_string() {
    let cond = FilterCondition::Contains {
        field: "x".into(),
        pattern: "1".into(),
    };

    assert!(!evaluate_condition(&ColumnValue::Int64(123), &cond));
}

// ════════════════════════════════════════════════════════════════
// filter_rows — 行级批量过滤
// ════════════════════════════════════════════════════════════════

/// 构造 n 行测试数据：每行 {id: i, age: 20 + i*10}
fn sample_rows(n: usize) -> Vec<HashMap<String, ColumnValue>> {
    (0..n)
        .map(|i| {
            HashMap::from([
                ("id".to_string(), ColumnValue::Int64(i as i64)),
                ("age".to_string(), ColumnValue::Int64(20 + (i as i64) * 10)),
            ])
        })
        .collect()
}

/// filter_rows：返回满足条件的行索引，顺序与输入一致
#[test]
fn filter_rows_returns_matching_indices_in_order() {
    let rows = sample_rows(5);

    let result = filter_rows(
        &rows,
        &group_of(FilterCondition::Gte {
            field: "age".into(),
            value: ColumnValue::Int64(40),
        }),
    );

    // age 序列：20,30,40,50,60 → >=40 为索引 2,3,4
    assert_eq!(result, vec![2, 3, 4]);
}

/// filter_rows：排除不满足条件的行
#[test]
fn filter_rows_excludes_non_matching_rows() {
    let rows = sample_rows(3);

    let result = filter_rows(
        &rows,
        &group_of(FilterCondition::Eq {
            field: "age".into(),
            value: ColumnValue::Int64(30),
        }),
    );

    // 仅 age=30（索引 1）匹配
    assert_eq!(result, vec![1]);
}

/// filter_rows：空条件组匹配所有行（.all() 对空迭代器为 true）
#[test]
fn filter_rows_empty_conditions_matches_all_rows() {
    let rows = sample_rows(4);

    let result = filter_rows(&rows, &FilterGroup { conditions: vec![] });

    assert_eq!(result, vec![0, 1, 2, 3], "空条件应保留全部行");
}

/// filter_rows：多条件 AND 语义——必须全部满足
#[test]
fn filter_rows_multiple_conditions_all_must_pass() {
    let rows = sample_rows(5);

    // age >= 30 AND age <= 40 → age∈{30,40} → 索引 1,2
    let group = FilterGroup {
        conditions: vec![
            FilterCondition::Gte {
                field: "age".into(),
                value: ColumnValue::Int64(30),
            },
            FilterCondition::Lte {
                field: "age".into(),
                value: ColumnValue::Int64(40),
            },
        ],
    };

    let result = filter_rows(&rows, &group);

    assert_eq!(result, vec![1, 2]);
}

/// filter_rows：行缺少被过滤字段 → get 返回 None → unwrap_or(false) → 排除该行
#[test]
fn filter_rows_field_absent_excludes_row() {
    let mut rows = sample_rows(3);
    // 第 1 行移除 age 字段
    rows[1].remove("age");

    let result = filter_rows(
        &rows,
        &group_of(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::Int64(0),
        }),
    );

    // 索引 1 缺 age → 被排除；索引 0、2 保留
    assert_eq!(result, vec![0, 2], "缺字段的行应被排除");
}

/// filter_rows：空输入返回空结果
#[test]
fn filter_rows_empty_input_returns_empty() {
    let rows: Vec<HashMap<String, ColumnValue>> = vec![];

    let result = filter_rows(
        &rows,
        &group_of(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::Int64(0),
        }),
    );

    assert!(result.is_empty());
}

/// filter_rows：某条件对该行返回 false（非数值）→ 整行排除
#[test]
fn filter_rows_condition_false_excludes_row() {
    let rows = vec![
        HashMap::from([("age".to_string(), ColumnValue::String("old".into()))]),
        HashMap::from([("age".to_string(), ColumnValue::Int64(50))]),
    ];

    let result = filter_rows(
        &rows,
        &group_of(FilterCondition::Gt {
            field: "age".into(),
            value: ColumnValue::Int64(10),
        }),
    );

    // 第 0 行 age 是 String → Gt 返回 false → 排除；仅索引 1 保留
    assert_eq!(result, vec![1]);
}

// ════════════════════════════════════════════════════════════════
// proptest — 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：对数值 v、阈值 t，Gte(v,t) ⟺ Gt(v,t) ∨ (v == t)
#[test]
fn proptest_gte_equals_gt_or_numeric_equal() {
    proptest!(|(v in -1000.0f64..1000.0, t in -1000.0f64..1000.0)| {
        let val = ColumnValue::Float64(v);
        let gt = FilterCondition::Gt { field: "x".into(), value: ColumnValue::Float64(t) };
        let gte = FilterCondition::Gte { field: "x".into(), value: ColumnValue::Float64(t) };

        let got_gt = evaluate_condition(&val, &gt);
        let got_gte = evaluate_condition(&val, &gte);

        prop_assert_eq!(got_gte, got_gt || v == t, "Gte 必须 == Gt 或数值相等");
    });
}

/// 不变量：Lte(v,t) ⟺ Lt(v,t) ∨ (v == t)
#[test]
fn proptest_lte_equals_lt_or_numeric_equal() {
    proptest!(|(v in -1000.0f64..1000.0, t in -1000.0f64..1000.0)| {
        let val = ColumnValue::Float64(v);
        let lt = FilterCondition::Lt { field: "x".into(), value: ColumnValue::Float64(t) };
        let lte = FilterCondition::Lte { field: "x".into(), value: ColumnValue::Float64(t) };

        let got_lt = evaluate_condition(&val, &lt);
        let got_lte = evaluate_condition(&val, &lte);

        prop_assert_eq!(got_lte, got_lt || v == t);
    });
}

/// 不变量：Between(lo,hi) 为真 ⟹ Gte(lo) ∧ Lte(hi) 同时为真
#[test]
fn proptest_between_implies_gte_and_lte() {
    proptest!(|(v in -500.0f64..500.0, lo in -500.0f64..500.0, hi in -500.0f64..500.0)| {
        let val = ColumnValue::Float64(v);
        let between = FilterCondition::Between {
            field: "x".into(),
            low: ColumnValue::Float64(lo),
            high: ColumnValue::Float64(hi),
        };

        if evaluate_condition(&val, &between) {
            let gte = FilterCondition::Gte { field: "x".into(), value: ColumnValue::Float64(lo) };
            let lte = FilterCondition::Lte { field: "x".into(), value: ColumnValue::Float64(hi) };
            prop_assert!(evaluate_condition(&val, &gte), "Between 真则 Gte(lo) 必真");
            prop_assert!(evaluate_condition(&val, &lte), "Between 真则 Lte(hi) 必真");
        }
    });
}

/// 不变量：filter_rows 返回的每个索引，其行必须满足全部条件（重新逐条校验）
#[test]
fn proptest_filter_rows_results_satisfy_all_conditions() {
    proptest!(|(ages in proptest::collection::vec(0.0f64..100.0, 0..50), threshold in 0.0f64..100.0)| {
        let rows: Vec<HashMap<String, ColumnValue>> = ages
            .iter()
            .map(|a| HashMap::from([("age".to_string(), ColumnValue::Float64(*a))]))
            .collect();
        let group = group_of(FilterCondition::Gte {
            field: "age".into(),
            value: ColumnValue::Float64(threshold),
        });

        let result = filter_rows(&rows, &group);

        // 暴力参照：应恰好等于 age >= threshold 的索引集合
        let expected: Vec<usize> = ages
            .iter()
            .enumerate()
            .filter(|(_, a)| **a >= threshold)
            .map(|(i, _)| i)
            .collect();
        prop_assert_eq!(&result, &expected);

        // 每个返回索引的行重新评估必须为 true（一致性）
        for &i in &result {
            let cond = &group.conditions[0];
            let v = rows[i].get(cond.field()).expect("字段存在");
            prop_assert!(evaluate_condition(v, cond));
        }
    });
}

/// 不变量：Gt 与 Lte 在同一阈值上互补——满足 Gt(t) 与 Lte(t) 的数值行数之和等于总数
#[test]
fn proptest_gt_and_lte_partition_numeric_rows() {
    proptest!(|(ages in proptest::collection::vec(-100.0f64..100.0, 1..60), t in -100.0f64..100.0)| {
        let rows: Vec<HashMap<String, ColumnValue>> = ages
            .iter()
            .map(|a| HashMap::from([("age".to_string(), ColumnValue::Float64(*a))]))
            .collect();

        let gt_count = filter_rows(
            &rows,
            &group_of(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Float64(t) }),
        )
        .len();
        let lte_count = filter_rows(
            &rows,
            &group_of(FilterCondition::Lte { field: "age".into(), value: ColumnValue::Float64(t) }),
        )
        .len();

        // 任意数值 v：要么 > t，要么 <= t → 互补且覆盖全集
        prop_assert_eq!(gt_count + lte_count, rows.len());
    });
}
