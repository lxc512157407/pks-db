use super::*;

use crate::columnar_store::ColumnValue;

use crate::pax_backend::PaxBlock;

fn col(vals: Vec<ColumnValue>) -> ColumnBlock {
    ColumnBlock::from_values(vals)
}

/// 块骨架：n 行，deleted 标记给定行。

fn blk(n: usize, deleted_rows: &[usize]) -> PaxBlock {
    let mut deleted = vec![false; n];

    for &i in deleted_rows {
        deleted[i] = true;
    }

    PaxBlock {
        keys: (1..=n as i64).collect(),

        columns: Vec::new(),

        deleted,

        row_count: n,

        bloom: None,

        evicted: false,

        estimated_size: 0,
            sorted_by_pk: false,
    }
}

#[test]

fn r25_has_deleted_arms() {
    assert!(!block_has_deleted(&blk(3, &[])));

    assert!(block_has_deleted(&blk(3, &[1])));
}

/// sum/sum_count 跳 deleted 与 null 的四象限（216-249）。

#[test]

fn r25_sum_skip_deleted_and_null() {
    // 值 [1, 2, 3, 4]，deleted 行 0，null 行 2 → 参与聚合 [2, 4]

    let c = col(vec![
        ColumnValue::I64(1),
        ColumnValue::I64(2),
        ColumnValue::Null,
        ColumnValue::I64(4),
    ]);

    let b = blk(4, &[0]);

    let (total, count) = sum_count_block_skip_deleted(&c, &b);

    assert_eq!(count, 2, "deleted+null 都不计数");

    assert!((total - 6.0).abs() < 1e-9, "sum=2+4，实际 {total}");

    assert!((sum_block_skip_deleted(&c, &b) - 6.0).abs() < 1e-9);

    // 全 deleted → 0/0

    let b_all = blk(4, &[0, 1, 2, 3]);

    let (total, count) = sum_count_block_skip_deleted(&c, &b_all);

    assert_eq!((total, count), (0.0, 0));
}

/// scan_block_max：deleted/null 跳过 + 全空 None（279-294）。

#[test]

fn r25_scan_block_max_arms() {
    let c = col(vec![
        ColumnValue::I64(1),
        ColumnValue::I64(9),
        ColumnValue::Null,
        ColumnValue::I64(4),
    ]);

    let b = blk(4, &[1]); // 最大值行被删 → 4 胜出

    assert_eq!(scan_block_max(&c, &b), Some(ColumnValue::F64(4.0)));

    let b_all = blk(4, &[0, 1, 2, 3]);

    assert_eq!(scan_block_max(&c, &b_all), None, "全删无极值");

    let c_null = col(vec![ColumnValue::Null, ColumnValue::Null]);

    assert_eq!(
        scan_block_max(&c_null, &blk(2, &[])),
        None,
        "全 null 无极值"
    );
}

/// pick_smaller 四象限（296-308）。

#[test]

fn r25_pick_smaller_matrix() {
    let v1 = Some(ColumnValue::I64(1));

    let v2 = Some(ColumnValue::I64(2));

    assert_eq!(pick_smaller(None, None), None);

    assert_eq!(pick_smaller(v1.clone(), None), v1.clone());

    assert_eq!(pick_smaller(None, v2.clone()), v2.clone());

    assert_eq!(pick_smaller(v1.clone(), v2.clone()), v1.clone(), "择小");

    assert_eq!(pick_smaller(v2, v1.clone()), v1, "择小");
}
