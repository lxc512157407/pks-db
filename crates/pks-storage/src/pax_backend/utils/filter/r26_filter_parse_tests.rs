use super::*;



#[test]

fn r26_extract_key_range_arms() {

    // 等值：双界同值

    let (lo, hi) = extract_key_range(&HashMap::from([("id".to_string(), serde_json::json!(5))]));

    assert_eq!((lo, hi), (Some(5), Some(5)));

    // $gt/$lte：开区间收拢（+1/-1）

    let (lo, hi) = extract_key_range(&HashMap::from([(

        "id".to_string(),

        serde_json::json!({"$gt": 3, "$lte": 9}),

    )]));

    assert_eq!((lo, hi), (Some(4), Some(9)));

    // $gte/$lt（key 字段名别名）

    let (lo, hi) = extract_key_range(&HashMap::from([(

        "key".to_string(),

        serde_json::json!({"$gte": 2, "$lt": 8}),

    )]));

    assert_eq!((lo, hi), (Some(2), Some(7)));

    // 未知操作符跳过

    let (lo, hi) = extract_key_range(&HashMap::from([(

        "id".to_string(),

        serde_json::json!({"$ne": 1}),

    )]));

    assert_eq!((lo, hi), (None, None));

    // 非 key 字段跳过

    let (lo, hi) = extract_key_range(&HashMap::from([(

        "name".to_string(),

        serde_json::json!(1),

    )]));

    assert_eq!((lo, hi), (None, None));

    // 非数值值跳过

    let (lo, hi) = extract_key_range(&HashMap::from([("id".to_string(), serde_json::json!("x"))]));

    assert_eq!((lo, hi), (None, None));

}



#[test]

fn r26_column_value_to_f64_matrix() {

    assert_eq!(column_value_to_f64(&ColumnValue::Null), 0.0);

    assert_eq!(column_value_to_f64(&ColumnValue::Bool(true)), 1.0);

    assert_eq!(column_value_to_f64(&ColumnValue::Bool(false)), 0.0);

    assert_eq!(column_value_to_f64(&ColumnValue::I64(-7)), -7.0);

    assert_eq!(column_value_to_f64(&ColumnValue::F64(2.5)), 2.5);

    // Str → 31 进制滚动哈希："ab" = 97*31 + 98 = 3105

    assert_eq!(column_value_to_f64(&ColumnValue::Str("ab".into())), 3105.0);

}



#[test]

fn r26_parse_filter_op_matrix() {

    // FilterOp/FilterValue 属 pks_gpu（经 super::* 继承作用域）

    assert!(matches!(

        parse_filter_op(&serde_json::json!(5)),

        Some(FilterOp::Eq(FilterValue::Int(5)))

    ));

    assert!(matches!(

        parse_filter_op(&serde_json::json!(1.5)),

        Some(FilterOp::Eq(FilterValue::Float(f))) if f == 1.5

    ));

    // 字符串 / 布尔（None）

    assert!(matches!(

        parse_filter_op(&serde_json::json!("s")),

        Some(FilterOp::Eq(FilterValue::Str(_)))

    ));

    assert!(parse_filter_op(&serde_json::json!(true)).is_none());

    // 对象操作符七臂

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$gt": 3})),

        Some(FilterOp::Gt(FilterValue::Int(3)))

    ));

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$gte": 2})),

        Some(FilterOp::Ge(FilterValue::Int(2)))

    ));

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$lt": 1.5})),

        Some(FilterOp::Lt(FilterValue::Float(f))) if f == 1.5

    ));

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$lte": 9})),

        Some(FilterOp::Le(FilterValue::Int(9)))

    ));

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$ne": 7})),

        Some(FilterOp::Ne(FilterValue::Int(7)))

    ));

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$in": [1, 2, 3]})),

        Some(FilterOp::In(_))

    ));

    // $in 空数组 → None；混合类型可用；未知操作符 → None；$gt 布尔 → None

    assert!(parse_filter_op(&serde_json::json!({"$in": []})).is_none());

    assert!(matches!(

        parse_filter_op(&serde_json::json!({"$in": [1, "a"]})),

        Some(FilterOp::In(_))

    ));

    assert!(parse_filter_op(&serde_json::json!({"$bogus": 1})).is_none());

    assert!(parse_filter_op(&serde_json::json!({"$gt": true})).is_none());

}

