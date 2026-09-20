//! 列级并行收益验证 bench
//!
//! 目的：验证"一个线程构建一列"是否比"一个线程构建所有列"更快。
//! 不改生产代码，只测 build_block_from_compact_values 的并行化收益。
//!
//! 三组对比：
//! A. 现状：1 线程串行构建全部 20 列（build_block_only）
//! B. 列级并行：rayon 每列一个 task（手写并行版）
//! C. 理论上限：纯 memcpy 20 列（跳过 CompactValue 解码，只测内存搬运）
//!
//! 数据规模：10 万行 / 100 万行，20 列定长（I64×10 + F64×10）

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::columnar_store::types::TypedColumn;
use pks_db::storage::columnar_store::{BLOCK_SIZE, ColumnBlock};
use pks_db::storage::pax_backend::PaxTable;
use pks_db::storage::pks_backend::CompactValue;
use rayon::prelude::*;
use std::time::Instant;

/// 20 列定长 schema：10 × I64 + 10 × F64
fn make_entity() -> EntityDef {
    let mut fields = Vec::with_capacity(20);
    for i in 0..10 {
        fields.push(FieldDef {
            name: format!("i{i}"),
            field_type: FieldType::I64,
            primary_key: i == 0,
            nullable: false,
            ..Default::default()
        });
    }
    for i in 0..10 {
        fields.push(FieldDef {
            name: format!("f{i}"),
            field_type: FieldType::F64,
            primary_key: false,
            nullable: false,
            ..Default::default()
        });
    }
    EntityDef {
        table_name: "bench".into(),
        cluster_by: None,
        fields,
        ..Default::default()
    }
}

/// 生成 num_rows 行 CompactValue（每行 20 列定长）
fn gen_rows(num_rows: usize) -> Vec<(i64, Vec<CompactValue>)> {
    let mut rows = Vec::with_capacity(num_rows);
    for i in 0..num_rows as i64 {
        let h = (i as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
        let mut vals = Vec::with_capacity(20);
        for _ in 0..10 {
            vals.push(CompactValue::I64(h ^ i));
        }
        for _ in 0..10 {
            vals.push(CompactValue::F64(h as f64 * 0.001));
        }
        rows.push((i, vals));
    }
    rows
}

/// 提前转置：行 → 列（零 clone move），供方案 B/C 使用
fn transpose(rows: Vec<(i64, Vec<CompactValue>)>) -> (Vec<i64>, Vec<Vec<CompactValue>>) {
    let num_rows = rows.len();
    let num_cols = 20;
    let keys: Vec<i64> = rows.iter().map(|(k, _)| *k).collect();
    let mut cols: Vec<Vec<CompactValue>> = (0..num_cols)
        .map(|_| Vec::with_capacity(num_rows))
        .collect();
    for (_, cvs) in rows.into_iter() {
        for (i, cv) in cvs.into_iter().enumerate() {
            if i < num_cols {
                cols[i].push(cv);
            }
        }
    }
    (keys, cols)
}

// ========================================================================
// 方案 A：现状——1 线程串行构建全部列（生产代码路径）
// ========================================================================
fn bench_serial_build(rows: &[Vec<(i64, Vec<CompactValue>)>], entity: &EntityDef) -> f64 {
    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let field_types: Vec<FieldType> = entity.fields.iter().map(|f| f.field_type.clone()).collect();
    let total_rows: usize = rows.iter().map(|r| r.len()).sum();

    let start = Instant::now();
    for chunk in rows {
        for block_chunk in chunk.chunks(BLOCK_SIZE) {
            let _ = PaxTable::build_block_only(block_chunk.to_vec(), &field_names, &field_types);
        }
    }
    let elapsed = start.elapsed();
    total_rows as f64 / elapsed.as_secs_f64()
}

// ========================================================================
// 方案 B：列级并行——每列一个 rayon task
// ========================================================================
fn bench_column_parallel_build(rows: &[Vec<(i64, Vec<CompactValue>)>], entity: &EntityDef) -> f64 {
    let field_types: Vec<FieldType> = entity.fields.iter().map(|f| f.field_type.clone()).collect();
    let total_rows: usize = rows.iter().map(|r| r.len()).sum();

    let start = Instant::now();
    for chunk in rows {
        for block_chunk in chunk.chunks(BLOCK_SIZE) {
            // 1. 转置
            let (keys, cols) = transpose(block_chunk.to_vec());
            let num_rows = keys.len();

            // 2. 列级并行构建：每列一个 task
            let columns: Vec<ColumnBlock> = (0..cols.len())
                .into_par_iter()
                .map(|col_idx| {
                    let cv = &cols[col_idx];
                    let ft = &field_types[col_idx];
                    build_single_column(cv, ft, num_rows)
                })
                .collect();
            // 不组装成完整 PaxBlock（测构建开销即可）
            std::hint::black_box(columns);
        }
    }
    let elapsed = start.elapsed();
    total_rows as f64 / elapsed.as_secs_f64()
}

/// 单列构建（从 build_block_from_compact_values 提取）
fn build_single_column(
    col_values: &[CompactValue],
    ft: &FieldType,
    num_rows: usize,
) -> ColumnBlock {
    let mut col = ColumnBlock::new();
    col.row_count = num_rows;
    let n = col_values.len();
    col.null_bitmap = vec![false; n];

    let kind = if matches!(ft, FieldType::F64) {
        1u8
    } else {
        0u8
    };
    col.data = match kind {
        1 => {
            let mut buf = Vec::with_capacity(n);
            for v in col_values {
                match v {
                    CompactValue::F64(x) => buf.push(*x),
                    CompactValue::I64(x) => buf.push(*x as f64),
                    _ => buf.push(0.0),
                }
            }
            TypedColumn::F64(buf.into())
        }
        _ => {
            let mut buf = Vec::with_capacity(n);
            for v in col_values {
                match v {
                    CompactValue::I64(x) => buf.push(*x),
                    CompactValue::U64(x) => buf.push(*x as i64),
                    _ => buf.push(0),
                }
            }
            TypedColumn::I64(buf.into())
        }
    };
    col.compute_zone_map();
    col
}

// ========================================================================
// 方案 C：理论上限——纯 memcpy（跳过 CompactValue 解码）
// ========================================================================
fn bench_memcpy_baseline(rows: &[Vec<(i64, Vec<CompactValue>)>]) -> f64 {
    let total_rows: usize = rows.iter().map(|r| r.len()).sum();

    let start = Instant::now();
    for chunk in rows {
        for block_chunk in chunk.chunks(BLOCK_SIZE) {
            let (_keys, cols) = transpose(block_chunk.to_vec());
            // 20 列纯 memcpy（10 × i64 + 10 × f64）
            let columns: Vec<(Vec<i64>, Vec<f64>)> = (0..20)
                .into_par_iter()
                .map(|col_idx| {
                    if col_idx < 10 {
                        let mut buf = Vec::with_capacity(cols[col_idx].len());
                        for v in &cols[col_idx] {
                            buf.push(if let CompactValue::I64(x) = *v { x } else { 0 });
                        }
                        (buf, Vec::new())
                    } else {
                        let mut buf = Vec::with_capacity(cols[col_idx].len());
                        for v in &cols[col_idx] {
                            buf.push(if let CompactValue::F64(x) = *v {
                                x
                            } else {
                                0.0
                            });
                        }
                        (Vec::new(), buf)
                    }
                })
                .collect();
            std::hint::black_box(columns);
        }
    }
    let elapsed = start.elapsed();
    total_rows as f64 / elapsed.as_secs_f64()
}

// ========================================================================
// 方案 D：批级列并行——整批转置，20 线程各构建自己那列的所有 chunk
// ========================================================================
fn bench_batch_column_parallel(rows: &[Vec<(i64, Vec<CompactValue>)>], entity: &EntityDef) -> f64 {
    let field_types: Vec<FieldType> = entity.fields.iter().map(|f| f.field_type.clone()).collect();
    let total_rows: usize = rows.iter().map(|r| r.len()).sum();

    let start = Instant::now();
    for chunk in rows {
        // 1. 整批一次性转置（不再按 BLOCK_SIZE 切）
        let (_keys, cols) = transpose(chunk.to_vec());
        let num_rows = _keys.len();

        // 2. 20 列并行：每列构建全部 num_rows 的 typed buffer（含 zone_map）
        //    每列数据量 = num_rows × 8 字节（10 万行 = 800KB，吃满 cache）
        let columns: Vec<ColumnBlock> = (0..cols.len())
            .into_par_iter()
            .map(|col_idx| build_single_column(&cols[col_idx], &field_types[col_idx], num_rows))
            .collect();
        std::hint::black_box(columns);
    }
    let elapsed = start.elapsed();
    total_rows as f64 / elapsed.as_secs_f64()
}

#[test]
fn bench_column_parallel_comparison() {
    let entity = make_entity();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    let sep = "=".repeat(72);

    println!("\n{sep}");
    println!("列级并行收益验证 bench（逻辑核数={cores}，20 列定长）");
    println!("{sep}\n");

    for &total_rows in &[100_000, 1_000_000] {
        // 切成 BLOCK_SIZE chunk 的序列
        let all_rows = gen_rows(total_rows);
        let chunks: Vec<Vec<(i64, Vec<CompactValue>)>> =
            all_rows.chunks(BLOCK_SIZE).map(|c| c.to_vec()).collect();

        println!("--- {total_rows} 行（{} 个 chunk）---", chunks.len());

        let a = bench_serial_build(&chunks, &entity);
        println!("  A. 现状(1线程全列):   {a:>12.0} ops/s");

        let b = bench_column_parallel_build(&chunks, &entity);
        println!(
            "  B. 块内列并行(20task/block): {b:>10.0} ops/s  ({:.2}x vs A)",
            b / a
        );

        let c = bench_memcpy_baseline(&chunks);
        println!(
            "  C. 纯memcpy理论上限:  {c:>12.0} ops/s  ({:.2}x vs A)",
            c / a
        );

        // 方案 D：整批作为单个 chunk 喂入
        let batch = vec![gen_rows(total_rows)];
        let d = bench_batch_column_parallel(&batch, &entity);
        println!(
            "  D. 批级列并行(20task/批):   {d:>10.0} ops/s  ({:.2}x vs A)",
            d / a
        );
        println!();
    }

    println!("{sep}\n");
}
