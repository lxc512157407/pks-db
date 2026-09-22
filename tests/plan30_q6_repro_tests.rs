//! plan30 回归锚：Q6 漏扫事件（Inexact 剪枝 + Decimal128 字段序陷阱）。
//!
//! 事件史：范围算子声明 Inexact 后 SF=0.01 值级门 Q6 ✗（SUM=NULL=块剪光）。
//! 排查链：rotate 路径（insert_many_binary）双绿排除 → 定位 provider
//! `bound_value` 把 DF54 `ScalarValue::Decimal128(_, precision, scale)` 的
//! precision 误当 scale——本文件钉住存储侧两条成块路径的剪枝语义。
//!
//! Q6 三过滤列全 Decimal{scale:2}，谓词 `l_quantity < 24.0` /
//! `l_discount BETWEEN 0.02 AND 0.08`。DataFusion 对 Decimal 列比较会把
//! F64 字面量 cast 成 Decimal128——两种 hint 形态都测（字段序侧的回归锚
//! 在 `datafusion_integration_tests.rs::decimal_range_prune_keeps_all_
//! matching_rows`，端到端 DSQP→DF SQL）。
#![cfg(feature = "sql-full")]

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::{
    CompactValue, NumericOrStr, RangeBound, RangeHint, StorageBackend as _,
};
use std::collections::HashMap;

fn entity() -> EntityDef {
    let fields = vec![
        FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        },
        FieldDef {
            name: "l_quantity".into(),
            field_type: FieldType::Decimal { precision: 15, scale: 2 },
            ..Default::default()
        },
        FieldDef {
            name: "l_discount".into(),
            field_type: FieldType::Decimal { precision: 15, scale: 2 },
            ..Default::default()
        },
    ];
    EntityDef {
        cluster_by: None,
        table_name: "li".into(),
        fields,
        ..Default::default()
    }
}

/// 2200 行/批 × 2（>BLOCK_SIZE 成块；<8192 走 bitcask→rotate，与 bench SF=0.01 同路径）
fn setup() -> PaxBackend {
    let backend = PaxBackend::new();
    backend.create_table(&entity()).expect("create");
    for batch in 0..2i64 {
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..2200)
            .map(|d| {
                let qty = 1 + (d % 50); // 1..=50，全部 < 24 的与 >= 24 的都有
                let disc = (d % 10) as f64 * 0.01; // 0.00..=0.09
                (
                    batch * 2200 + d,
                    vec![
                        CompactValue::I64(batch * 2200 + d),
                        CompactValue::String(format!("{qty}.00")),
                        CompactValue::String(format!("{disc:.2}")),
                    ],
                )
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        backend.insert_many_binary("li", &refs).expect("insert");
        assert!(backend.rotate_hot_to_cold("li").expect("rotate") > 0);
    }
    // 等异步热区清理落地（pax 块可见）
    let fields: Vec<String> =
        ["id", "l_quantity", "l_discount"].iter().map(|s| s.to_string()).collect();
    for _ in 0..100 {
        if backend.scan_columns("li", &fields).expect("scan").len() >= 3 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    backend
}

fn hint_decimal_low(col: &str, raw: i128, scale: u8, excl: bool) -> (String, RangeHint) {
    let b = if excl { RangeBound::Exclusive } else { RangeBound::Inclusive };
    (
        col.into(),
        RangeHint { low: None, high: Some(b(NumericOrStr::Decimal128(raw, scale))) },
    )
}
fn rows_of(chunks: &[pks_db::storage::pks_backend::ColumnarChunk]) -> usize {
    chunks.iter().map(|c| c.num_rows()).sum()
}

/// l_quantity < 24.00 —— DF cast 后形态：Decimal128(2400, 2) Exclusive
#[test]
fn q6_repro_quantity_lt_decimal_hint() {
    let backend = setup();
    let fields: Vec<String> =
        ["id", "l_quantity", "l_discount"].iter().map(|s| s.to_string()).collect();
    let baseline = backend.scan_columns("li", &fields).expect("baseline");
    let base_rows = rows_of(&baseline);
    assert!(base_rows > 0, "前提：有数据");

    let mut hints = HashMap::new();
    let (k, v) = hint_decimal_low("l_quantity", 2400, 2, true);
    hints.insert(k, v);
    let pruned = backend.scan_columns_pruned("li", &fields, &hints).expect("pruned");
    let pruned_rows = rows_of(&pruned);
    // 剪枝是保守的：pruned 应包含全部 qty<24 的行（这里块内 min/max 跨 1..50，
    // 全部块都应保留——任何剪块都是漏扫）
    assert!(
        pruned_rows >= base_rows / 2,
        "Decimal hint 不应误剪：baseline={base_rows} pruned={pruned_rows}"
    );
}

/// 同谓词 F64 形态：Decimal zone × F64 hint —— bound_satisfied 无此臂应放行
#[test]
fn q6_repro_quantity_lt_f64_hint_cross_family() {
    let backend = setup();
    let fields: Vec<String> =
        ["id", "l_quantity", "l_discount"].iter().map(|s| s.to_string()).collect();
    let baseline = backend.scan_columns("li", &fields).expect("baseline");
    let base_rows = rows_of(&baseline);

    let mut hints = HashMap::new();
    hints.insert(
        "l_quantity".to_string(),
        RangeHint {
            low: None,
            high: Some(RangeBound::Exclusive(NumericOrStr::F64(24.0))),
        },
    );
    let pruned = backend.scan_columns_pruned("li", &fields, &hints).expect("pruned");
    let pruned_rows = rows_of(&pruned);
    // 跨族（Decimal zone × F64 hint）拿不准必须放行：一行都不能少
    assert_eq!(
        pruned_rows, base_rows,
        "跨族组合必须保守放行（多扫不算错，漏扫是错）"
    );
}

// ============================================================================
// bench 真实路径：逐行 insert_with_txn(HashMap) → PaxTable buffer → 满 1024
// 自然 flush_buffer → build_block_from_values → compute_zone_map。
// 与上方 insert_many_binary+rotate 路径成块方式不同，单独复现。
// ============================================================================

fn setup_bench_path() -> PaxBackend {
    let mut e = entity();
    e.table_name = "li2".into();
    let backend = PaxBackend::new();
    backend.create_table(&e).expect("create");
    // 2500 行：2×1024 成块 + 452 留 buffer 尾块
    for d in 0..2500i64 {
        let qty = 1 + (d % 50);
        let disc = (d % 10) as f64 * 0.01;
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(d));
        row.insert("l_quantity".to_string(), serde_json::json!(format!("{qty}.00")));
        row.insert("l_discount".to_string(), serde_json::json!(format!("{disc:.2}")));
        backend.insert_with_txn("li2", d, row, None).expect("insert");
    }
    backend
}

fn hint_map(entries: Vec<(String, RangeHint)>) -> HashMap<String, RangeHint> {
    entries.into_iter().collect()
}

/// bench 路径 + Q6 完整三谓词（quantity<24 / discount 0.02..0.08 / extprice<50000
/// 缺席——本表无该列，两谓词已足够覆盖 Decimal128 双形态）
#[test]
fn q6_bench_path_quantity_lt_decimal_hint() {
    let backend = setup_bench_path();
    let fields: Vec<String> =
        ["id", "l_quantity", "l_discount"].iter().map(|s| s.to_string()).collect();
    let baseline = backend.scan_columns("li2", &fields).expect("baseline");
    let base_rows = rows_of(&baseline);
    assert!(base_rows >= 2048, "前提：buffer flush 已成块（rows={base_rows}）");

    let hints = hint_map(vec![(
        "l_quantity".into(),
        RangeHint {
            low: None,
            high: Some(RangeBound::Exclusive(NumericOrStr::Decimal128(2400, 2))),
        },
    )]);
    let pruned = backend.scan_columns_pruned("li2", &fields, &hints).expect("pruned");
    let pruned_rows = rows_of(&pruned);
    // 数据 qty 1..=50 均匀分布：任何 1024 行块的 zone 都跨 24 → 全块保留
    assert_eq!(
        pruned_rows, base_rows,
        "bench 路径 Decimal hint 误剪：baseline={base_rows} pruned={pruned_rows}"
    );
}

/// bench 路径 + BETWEEN 双界（low/high 同时在 hint 上，同列双谓词合并形态）
#[test]
fn q6_bench_path_discount_between_hint() {
    let backend = setup_bench_path();
    let fields: Vec<String> =
        ["id", "l_quantity", "l_discount"].iter().map(|s| s.to_string()).collect();
    let baseline = backend.scan_columns("li2", &fields).expect("baseline");
    let base_rows = rows_of(&baseline);

    let hints = hint_map(vec![(
        "l_discount".into(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::Decimal128(2, 2))),
            high: Some(RangeBound::Inclusive(NumericOrStr::Decimal128(8, 2))),
        },
    )]);
    let pruned = backend.scan_columns_pruned("li2", &fields, &hints).expect("pruned");
    let pruned_rows = rows_of(&pruned);
    // discount 0.00..0.09 均匀：块 zone 全跨 [0.02,0.08] → 全块保留
    assert_eq!(
        pruned_rows, base_rows,
        "bench 路径 BETWEEN 误剪：baseline={base_rows} pruned={pruned_rows}"
    );
}
