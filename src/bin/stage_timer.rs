//! 分阶段计时：定位 insert_batch_compact 25 列的真实瓶颈
//!
//! 运行：cargo run --release --features gpu,manual-bench --bin stage_timer
use std::time::Instant;

use pks_db::storage::columnar_store::block::{BLOCK_SIZE, ColumnBlock};
use pks_db::storage::columnar_store::table::{ColumnDef, ColumnarSchema, ColumnarTable};
use pks_db::storage::columnar_store::types::{ColumnType, ColumnValue};

fn make_schema(name: &str, cols: &[(&str, ColumnType)]) -> ColumnarSchema {
    ColumnarSchema {
        table_name: name.to_string(),
        columns: cols
            .iter()
            .map(|(n, t)| ColumnDef {
                name: n.to_string(),
                col_type: t.clone(),
                nullable: true,
                dim: None,
            })
            .collect(),
    }
}

fn main() {
    let n = 200_000usize;

    // 25 列混合类型
    let real_cols: Vec<(&str, ColumnType)> = vec![
        ("id", ColumnType::I64),
        ("user_id", ColumnType::I64),
        ("amount", ColumnType::F64),
        ("price", ColumnType::F64),
        ("status", ColumnType::I32),
        ("category", ColumnType::Str),
        ("name", ColumnType::Str),
        ("ts", ColumnType::Timestamp),
        ("duration", ColumnType::I64),
        ("count", ColumnType::I32),
        ("rate", ColumnType::F32),
        ("score", ColumnType::F64),
        ("tag", ColumnType::Str),
        ("region", ColumnType::Str),
        ("flag", ColumnType::I64),
        ("volume", ColumnType::I64),
        ("weight", ColumnType::F64),
        ("latitude", ColumnType::F64),
        ("longitude", ColumnType::F64),
        ("version", ColumnType::I32),
        ("priority", ColumnType::I32),
        ("amount2", ColumnType::F64),
        ("city", ColumnType::Str),
        ("device", ColumnType::Str),
        ("seq", ColumnType::I64),
    ];
    let schema = make_schema("stage", &real_cols);
    let n_cols = real_cols.len();

    // 预生成行数据
    let gen_start = Instant::now();
    let rows: Vec<Vec<ColumnValue>> = (0..n)
        .map(|i| {
            vec![
                ColumnValue::I64(i as i64),
                ColumnValue::I64((i as i64).wrapping_mul(3)),
                ColumnValue::F64(i as f64 * 1.1),
                ColumnValue::F64(i as f64 * 2.2),
                ColumnValue::I32((i % 1000) as i32),
                ColumnValue::Str(format!("cat_{}", i % 50)),
                ColumnValue::Str(format!("name_{}", i)),
                ColumnValue::Timestamp(i as i64 * 1000),
                ColumnValue::I64((i % 3600) as i64),
                ColumnValue::I32((i % 100) as i32),
                ColumnValue::F32(i as f32 * 0.1),
                ColumnValue::F64(i as f64 * 0.5),
                ColumnValue::Str(format!("tag_{}", i % 20)),
                ColumnValue::Str(format!("region_{}", i % 10)),
                ColumnValue::I64((i % 2) as i64),
                ColumnValue::I64(i as i64 * 100),
                ColumnValue::F64(i as f64 * 0.01),
                ColumnValue::F64(39.0 + (i % 10) as f64),
                ColumnValue::F64(116.0 + (i % 10) as f64),
                ColumnValue::I32((i % 5) as i32),
                ColumnValue::I32((i % 3) as i32),
                ColumnValue::F64(i as f64 * 3.3),
                ColumnValue::Str(format!("city_{}", i % 100)),
                ColumnValue::Str(format!("dev_{}", i % 30)),
                ColumnValue::I64(i as i64),
            ]
        })
        .collect();
    let gen_ms = gen_start.elapsed().as_millis();
    println!("数据生成: {}ms ({}行×{}列)", gen_ms, n, n_cols);

    // ── 阶段 1：按列提取（转置 + clone）──
    let t1 = Instant::now();
    let cols_data: Vec<Vec<ColumnValue>> = (0..n_cols)
        .map(|col_idx| {
            rows.iter()
                .map(|row| row.get(col_idx).cloned().unwrap_or(ColumnValue::Null))
                .collect()
        })
        .collect();
    let t1_us = t1.elapsed().as_micros();

    // ── 阶段 2：from_values（ColumnValue → TypedColumn 归一化）──
    let t2 = Instant::now();
    let typed_cols: Vec<_> = cols_data
        .iter()
        .map(|col| {
            (0..col.len())
                .step_by(BLOCK_SIZE)
                .map(|start| {
                    let end = (start + BLOCK_SIZE).min(col.len());
                    let chunk = col.get(start..end).unwrap_or(col).to_vec();
                    ColumnBlock::from_values(chunk)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let t2_us = t2.elapsed().as_micros();

    // ── 阶段 3：compute_zone_map_and_encode（统计 + 编码）──
    let t3 = Instant::now();
    let mut typed_cols = typed_cols;
    for col_blocks in typed_cols.iter_mut() {
        for block in col_blocks.iter_mut() {
            block.compute_zone_map_and_encode();
        }
    }
    let t3_us = t3.elapsed().as_micros();

    let total_us = t1_us + t2_us + t3_us;
    let total_ms = total_us as f64 / 1000.0;

    println!("\n=== 分阶段耗时 (25列×200k行) ===");
    println!(
        "阶段1 按列提取(clone):   {:>8.1}ms  ({:>5.1}%)",
        t1_us as f64 / 1000.0,
        t1_us as f64 / total_us as f64 * 100.0
    );
    println!(
        "阶段2 from_values:       {:>8.1}ms  ({:>5.1}%)",
        t2_us as f64 / 1000.0,
        t2_us as f64 / total_us as f64 * 100.0
    );
    println!(
        "阶段3 zone_map+encode:   {:>8.1}ms  ({:>5.1}%)",
        t3_us as f64 / 1000.0,
        t3_us as f64 / total_us as f64 * 100.0
    );
    println!("总计:                    {:>8.1}ms", total_ms);
    println!(
        "吞吐:                    {:>8.0} rows/s",
        n as f64 / total_ms * 1000.0
    );

    // ── 对比：整体 insert_batch_compact ──
    let t_full = Instant::now();
    let mut table = ColumnarTable::new(schema);
    table.insert_batch_compact(rows.clone());
    let full_us = t_full.elapsed().as_micros();
    let full_ms = full_us as f64 / 1000.0;
    println!("\n=== 整体 insert_batch_compact ===");
    println!("耗时: {:>8.1}ms", full_ms);
    println!("吞吐: {:>8.0} rows/s", n as f64 / full_ms * 1000.0);

    // ── 单独测 Str clone 成本 ──
    let str_col_idx = 6; // name 列
    let t_str = Instant::now();
    let _str_clones: Vec<ColumnValue> = rows
        .iter()
        .map(|row| row.get(str_col_idx).cloned().unwrap_or(ColumnValue::Null))
        .collect();
    let str_us = t_str.elapsed().as_micros();
    println!("\n=== 单列 Str clone 成本 ===");
    println!(
        "1列Str clone: {:.1}ms (×12 Str列 ≈ {:.1}ms)",
        str_us as f64 / 1000.0,
        str_us as f64 / 1000.0 * 12.0
    );
}
