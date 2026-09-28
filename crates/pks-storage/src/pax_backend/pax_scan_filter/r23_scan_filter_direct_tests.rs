use super::*;

use crate::columnar_store::types::TypedColumn;

use crate::columnar_store::{ColumnBlock, Encoding};

use crate::pax_backend::pax_blocks::PaxBlock;

use pks_bitcask::bloom::FieldBloomFilters;

use std::sync::Arc;

fn names() -> Arc<Vec<String>> {
    Arc::new(vec!["id".to_string(), "name".to_string()])
}

fn i64_block(vals: Vec<i64>, deleted: Vec<bool>) -> PaxBlock {
    let n = vals.len();

    PaxBlock {
        keys: (1..=n as i64).collect(),

        columns: vec![ColumnBlock {
            data: TypedColumn::I64(Arc::new(vals)),

            pending: Vec::new(),

            null_bitmap: vec![false; n],

            zone_map: None,

            encoding: Encoding::Plain,

            row_count: n,
        }],

        deleted,

        row_count: n,

        bloom: None,

        evicted: false,

        estimated_size: 0,
    }
}

fn spec_of(json: serde_json::Value) -> Vec<(usize, pks_common::protocol_types::FilterOp)> {
    vec![(0, pks_common::protocol_types::parse_filter("id", &json))]
}

#[test]

fn r23_bloom_none_and_in_arms() {
    // bloom 缺位 → 恒不排除（短路臂）

    let block = i64_block(vec![1, 2], vec![false; 2]);

    let filters = HashMap::from([("owner".to_string(), serde_json::json!("alice"))]);

    assert!(!super::super::PaxTable::bloom_rejects_block(
        &block, &filters
    ));

    // 带 bloom：等值命中不排除 / 未命中排除 / $in 全排除与 OR 语义 /

    // $in 非字符串元素按"不在"计 / 非 $in 对象不排除

    let mut bf = FieldBloomFilters::new();

    bf.insert("owner", "alice", 8);

    let mut block = i64_block(vec![1, 2], vec![false; 2]);

    block.bloom = Some(bf);

    let t = super::super::PaxTable::bloom_rejects_block;

    assert!(!t(
        &block,
        &HashMap::from([("owner".to_string(), serde_json::json!("alice"))])
    ));

    assert!(t(
        &block,
        &HashMap::from([("owner".to_string(), serde_json::json!("ghost"))])
    ));

    assert!(t(
        &block,
        &HashMap::from([(
            "owner".to_string(),
            serde_json::json!({"$in": ["g1", "g2"]})
        )])
    ));

    assert!(!t(
        &block,
        &HashMap::from([(
            "owner".to_string(),
            serde_json::json!({"$in": ["alice", "g1"]})
        )])
    ));

    assert!(t(
        &block,
        &HashMap::from([("owner".to_string(), serde_json::json!({"$in": [1, 2]}))])
    ));

    assert!(!t(
        &block,
        &HashMap::from([("owner".to_string(), serde_json::json!({"$gte": 1}))])
    ));
}

#[test]

fn r23_assemble_missing_col_null() {
    let block = i64_block(vec![7], vec![false]);

    // 列数 < 字段数：缺列 Null（109）

    let full = super::super::PaxTable::assemble_row_values(&block, 0, 2);

    assert!(matches!(full[1], CompactValue::Null));

    // 投影版：越界列索引 Null（124-128）

    let proj_vals = super::super::PaxTable::assemble_row_values_projected(&block, 0, &[0, 5]);

    assert!(matches!(proj_vals[1], CompactValue::Null));

    // 编排：proj Some 走投影版 / None 走全列（142-144）

    let spec = ProjectionSpec {
        col_indices: vec![0],

        field_names_arc: Arc::new(vec!["id".to_string()]),
    };

    assert_eq!(
        super::super::PaxTable::assemble_row_for_output(&block, 0, 2, Some(&spec)).len(),
        1
    );

    assert_eq!(
        super::super::PaxTable::assemble_row_for_output(&block, 0, 1, None).len(),
        1
    );
}

#[test]

fn r23_simd_scan_block_paths() {
    let nm = names();

    // 命中 + deleted 行剔除

    let block = i64_block(vec![5, 6, 5], vec![false, true, false]);

    let rows = super::super::PaxTable::simd_scan_block(&block, 0, 5, &nm, 1, None)
        .expect("i64 列应走 SIMD");

    assert_eq!(rows.iter().map(|r| r.key).collect::<Vec<_>>(), vec![1, 3]);

    // 列索引越界 → None（161-163）

    assert!(super::super::PaxTable::simd_scan_block(&block, 9, 5, &nm, 1, None).is_none());

    // proj Some：输出行用投影字段名（165/174）

    let spec = ProjectionSpec {
        col_indices: vec![0],

        field_names_arc: Arc::new(vec!["p".to_string()]),
    };

    let rows = super::super::PaxTable::simd_scan_block(&block, 0, 5, &nm, 1, Some(&spec))
        .expect("proj 路径");

    assert_eq!(rows[0].field_names.as_ref(), &vec!["p".to_string()]);
}

#[test]

fn r23_simd_op_dispatch_matrix() {
    let nm = names();

    let block = i64_block(vec![1, 2, 3, 4], vec![false; 4]);

    let run = |op: pks_common::protocol_types::FilterOp| {
        super::super::PaxTable::simd_scan_block_op(&block, 0, &op, &nm, 1, None)
    };

    // Eq/Ne/Gt/Gte/Lt/Lte 六比较臂

    assert_eq!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!(2)
        ))
        .unwrap()[0]
            .key,
        2
    );

    assert_eq!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$ne": 2})
        ))
        .unwrap()
        .len(),
        3
    );

    assert_eq!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$gt": 2.0})
        ))
        .unwrap()
        .len(),
        2
    );

    assert_eq!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$gte": 2.0})
        ))
        .unwrap()
        .len(),
        3
    );

    assert_eq!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$lt": 3.0})
        ))
        .unwrap()
        .len(),
        2
    );

    assert_eq!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$lte": 3.0})
        ))
        .unwrap()
        .len(),
        3
    );

    // 非整数阈值 → 回退 None（213-215）

    assert!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$gt": 2.5})
        ))
        .is_none()
    );

    // In 不支持 SIMD → None（236）

    assert!(
        run(pks_common::protocol_types::parse_filter(
            "id",
            &serde_json::json!({"$in": [1, 2]})
        ))
        .is_none()
    );

    // Decimal128 列 → None（200-205）

    let mut dec_block = i64_block(vec![1], vec![false]);

    dec_block.columns[0].data = TypedColumn::Decimal128(Arc::new(vec![100i128]), 2);

    assert!(
        super::super::PaxTable::simd_scan_block_op(
            &dec_block,
            0,
            &pks_common::protocol_types::parse_filter("id", &serde_json::json!(1)),
            &nm,
            1,
            None,
        )
        .is_none()
    );
}

#[test]

fn r23_scalar_missing_col_and_logical_proj() {
    let nm = names();

    let block = i64_block(vec![5, 6], vec![false, false]);

    // 过滤列越界 → 逐行 false（278-280）→ 空集

    let out = super::super::PaxTable::scalar_scan_block(
        &block,
        &[(
            9,
            pks_common::protocol_types::parse_filter("id", &serde_json::json!(5)),
        )],
        &nm,
        1,
        None,
    );

    assert!(out.is_empty(), "缺列过滤应全不匹配");

    // 正常匹配

    let out = super::super::PaxTable::scalar_scan_block(
        &block,
        &[(
            0,
            pks_common::protocol_types::parse_filter("id", &serde_json::json!(5)),
        )],
        &nm,
        1,
        None,
    );

    assert_eq!(out.iter().map(|r| r.key).collect::<Vec<_>>(), vec![1]);

    // 逻辑路径 + 投影输出（321-330）；deleted 短表 get 兜底（309-310）

    let mut short = i64_block(vec![5, 6, 5], vec![false]);

    short.deleted = vec![false];

    let spec = ProjectionSpec {
        col_indices: vec![0],

        field_names_arc: Arc::new(vec!["p".to_string()]),
    };

    let rows = super::super::PaxTable::scalar_scan_block_logical(
        &short,
        &HashMap::from([("$or".to_string(), serde_json::json!([{"id": 5}, {"id": 6}]))]),
        &nm,
        1,
        Some(&spec),
    );

    assert_eq!(rows.len(), 3, "deleted 短表按 get 兜底不剪行");

    assert_eq!(rows[0].field_names.as_ref(), &vec!["p".to_string()]);
}
