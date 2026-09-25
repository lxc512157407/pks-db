/// 列存引擎性能基准测试
///
/// 覆盖维度（对应 todo 任务5）：
/// 1. 批量写入 benchmark（insert_batch 并行路径 vs 逐行 insert_row，验证 5M+ ops/s 目标）
/// 2. 聚合快路径 benchmark（Sum/Avg/Min/Max 直接迭代 typed slice）
/// 3. SIMD 过滤 benchmark（as_i64_slice 直接 load vs 标量 get 回退）
/// 4. 零拷贝接口 benchmark（typed slice 迭代 vs ColumnValue 物化）
///
/// 运行：cargo bench --features manual-bench --bench columnar_perf_benchmark
use std::collections::HashMap;
use std::time::Instant;

use pks_db::storage::columnar_store::block::ColumnBlock;
use pks_db::storage::columnar_store::table::{ColumnDef, ColumnarSchema, ColumnarTable};
use pks_db::storage::columnar_store::types::{ColumnType, ColumnValue};
use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;

// ─────────────────────── 工具函数 ───────────────────────

struct BenchResult {
    name: String,
    iters: usize,
    us_per_op: f64,
}

fn run_bench<F: FnMut()>(name: &str, iters: usize, warmup: usize, mut f: F) -> BenchResult {
    for _ in 0..warmup {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let us = start.elapsed().as_micros() as f64 / iters as f64;
    BenchResult {
        name: name.to_string(),
        iters,
        us_per_op: us,
    }
}

fn print_result(r: &BenchResult) {
    let ops = if r.us_per_op > 0.0 {
        1_000_000.0 / r.us_per_op
    } else {
        f64::INFINITY
    };
    println!(
        "  {:<40} {:>10.2} µs/op  {:>14.0} ops/s  ({} iters)",
        r.name, r.us_per_op, ops, r.iters
    );
}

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

fn make_i64_rows(n: usize) -> Vec<HashMap<String, ColumnValue>> {
    (0..n)
        .map(|i| {
            let mut row = HashMap::new();
            row.insert("id".into(), ColumnValue::I64(i as i64));
            row.insert("val".into(), ColumnValue::I64((i as i64).wrapping_mul(7)));
            row
        })
        .collect()
}

fn make_f64_block(n: usize) -> ColumnBlock {
    let vals: Vec<ColumnValue> = (0..n).map(|i| ColumnValue::F64(i as f64 * 1.1)).collect();
    let mut block = ColumnBlock::from_values(vals);
    block.compute_zone_map();
    block
}

fn make_i64_block(n: usize) -> ColumnBlock {
    let vals: Vec<ColumnValue> = (0..n).map(|i| ColumnValue::I64(i as i64)).collect();
    let mut block = ColumnBlock::from_values(vals);
    block.compute_zone_map();
    block
}

// ─────────────────────── 1. 批量写入 ───────────────────────

fn bench_batch_insert() {
    println!("\n=== 1. 批量写入 benchmark ===");
    // 200k 行：达到 rayon 并行阈值，充分体现 fork-join 优势
    let n = 200_000;
    let rows = make_i64_rows(n);
    let schema = make_schema("bench", &[("id", ColumnType::I64), ("val", ColumnType::I64)]);

    // 并行 insert_batch（计时只包含 table 构建，rows 已预生成）
    let r = run_bench("insert_batch (并行, 200k 行)", 5, 1, || {
        let mut table = ColumnarTable::new(schema.clone());
        table.insert_batch(rows.clone());
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let batch_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 批量吞吐: {:.0} rows/s", batch_ops);

    // 逐行 insert_row（对比基线）
    let r = run_bench("insert_row (逐行, 200k 行)", 3, 1, || {
        let mut table = ColumnarTable::new(schema.clone());
        for row in &rows {
            table.insert_row(row.clone());
        }
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let row_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 逐行吞吐: {:.0} rows/s", row_ops);
    println!("  → 加速比: {:.2}x", batch_ops / row_ops);

    // 纯构建性能（无 HashMap 抽取开销，隔离构建成本）
    let vals: Vec<ColumnValue> = (0..n).map(|i| ColumnValue::I64(i as i64)).collect();
    let r = run_bench("from_values+zone_map (纯构建 200k)", 5, 1, || {
        let mut block = ColumnBlock::from_values(vals.clone());
        block.compute_zone_map();
        std::hint::black_box(&mut block);
    });
    print_result(&r);
    let build_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 纯构建吞吐: {:.0} rows/s (无 HashMap 开销)", build_ops);

    // compact 批量插入（无 HashMap，按列序数组，最高吞吐路径）
    let compact_rows: Vec<Vec<ColumnValue>> = (0..n)
        .map(|i| vec![ColumnValue::I64(i as i64), ColumnValue::I64((i as i64).wrapping_mul(7))])
        .collect();
    let r = run_bench("insert_batch_compact (无HashMap, 200k)", 5, 1, || {
        let mut table = ColumnarTable::new(schema.clone());
        table.insert_batch_compact(compact_rows.clone());
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let compact_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → compact 吞吐: {:.0} rows/s", compact_ops);
    println!("  → vs insert_batch(HashMap): {:.2}x", compact_ops / batch_ops);

    // 宽表测试（10 列）：验证列数多时并行优势
    let wide_schema = make_schema("wide", &[
        ("c0", ColumnType::I64), ("c1", ColumnType::I64), ("c2", ColumnType::I64),
        ("c3", ColumnType::I64), ("c4", ColumnType::I64), ("c5", ColumnType::I64),
        ("c6", ColumnType::I64), ("c7", ColumnType::I64), ("c8", ColumnType::I64),
        ("c9", ColumnType::I64),
    ]);
    let wide_rows: Vec<HashMap<String, ColumnValue>> = (0..n)
        .map(|i| {
            let mut row = HashMap::new();
            for c in 0..10 {
                row.insert(format!("c{}", c), ColumnValue::I64(i as i64 + c));
            }
            row
        })
        .collect();

    let r = run_bench("insert_batch 宽表 (10列×200k)", 3, 1, || {
        let mut table = ColumnarTable::new(wide_schema.clone());
        table.insert_batch(wide_rows.clone());
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let wide_batch = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 宽表并行吞吐: {:.0} rows/s", wide_batch);

    let r = run_bench("insert_row 宽表 (10列×200k)", 2, 1, || {
        let mut table = ColumnarTable::new(wide_schema.clone());
        for row in &wide_rows {
            table.insert_row(row.clone());
        }
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let wide_row = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 宽表逐行吞吐: {:.0} rows/s", wide_row);
    println!("  → 宽表加速比: {:.2}x", wide_batch / wide_row);

    // ── 真实宽表测试（25 列混合类型 × compact 路径）──
    // 模拟真实业务表：i64/f64/str 三种主要类型混合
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
    let real_schema = make_schema("real_wide", &real_cols);

    // 生成混合类型行数据
    let real_rows: Vec<Vec<ColumnValue>> = (0..n)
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

    let r = run_bench("insert_batch_compact 真实宽表 (25列混合×200k)", 3, 1, || {
        let mut table = ColumnarTable::new(real_schema.clone());
        table.insert_batch_compact(real_rows.clone());
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let real_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 25列混合 compact 吞吐: {:.0} rows/s", real_ops);
    println!("  → 25列 vs 2列 compact: {:.2}x", real_ops / compact_ops);
}

// ─────────────────────── 2. 聚合快路径 ───────────────────────

fn bench_aggregation() {
    println!("\n=== 2. 聚合快路径 benchmark (100k 行 I64) ===");
    let n = 100_000;
    let block = make_i64_block(n);
    let blocks = vec![block];

    // Sum 快路径（as_i64_slice 直接迭代）
    let r = run_bench("Sum (typed slice 快路径)", 100, 5, || {
        let sum: f64 = blocks
            .iter()
            .map(|b| b.sum_numeric())
            .sum();
        std::hint::black_box(sum);
    });
    print_result(&r);

    // Count（null_bitmap，零值扫描）
    let r = run_bench("Count (null_bitmap 快路径)", 100, 5, || {
        let c: usize = blocks.iter().map(|b| b.count_non_null()).sum();
        std::hint::black_box(c);
    });
    print_result(&r);

    // Min（typed slice 极值）
    let r = run_bench("Min (typed slice 快路径)", 100, 5, || {
        let m = blocks.iter().filter_map(|b| b.min_value()).min_by(|a, b| {
            a.as_i64().unwrap_or(0).cmp(&b.as_i64().unwrap_or(0))
        });
        std::hint::black_box(m);
    });
    print_result(&r);

    // 对比：逐行物化 Sum（慢路径）
    let r = run_bench("Sum (逐行物化慢路径)", 50, 2, || {
        let sum: i64 = blocks
            .iter()
            .flat_map(|b| (0..b.row_count).filter_map(move |i| b.get(i).and_then(|v| v.as_i64())))
            .sum();
        std::hint::black_box(sum);
    });
    print_result(&r);
}

// ─────────────────────── 3. SIMD 过滤 ───────────────────────

fn bench_simd_filter() {
    println!("\n=== 3. SIMD 过滤 benchmark (100k 行 I64) ===");
    let n = 100_000;
    let block = make_i64_block(n);
    let threshold = n as i64 / 2;

    // 快路径：as_i64_slice 直接迭代（编译器自动向量化）
    let r = run_bench("filter as_i64_slice (SIMD 友好)", 50, 3, || {
        let slice = block.as_i64_slice().unwrap();
        let count = slice.iter().filter(|&&v| v > threshold).count();
        std::hint::black_box(count);
    });
    print_result(&r);

    // 慢路径：逐行 get → ColumnValue 物化
    let r = run_bench("filter get 物化 (标量回退)", 30, 2, || {
        let count = (0..block.row_count)
            .filter_map(|i| block.get(i))
            .filter(|v| v.as_i64().unwrap_or(0) > threshold)
            .count();
        std::hint::black_box(count);
    });
    print_result(&r);
}

// ─────────────────────── 4. 零拷贝接口 ───────────────────────

fn bench_zero_copy() {
    println!("\n=== 4. 零拷贝接口 benchmark (100k 行) ===");
    let n = 100_000;

    // F64 零拷贝迭代 vs 物化
    let fblock = make_f64_block(n);

    let r = run_bench("F64 as_f64_slice 迭代", 100, 5, || {
        let slice = fblock.as_f64_slice().unwrap();
        let s: f64 = slice.iter().sum();
        std::hint::black_box(s);
    });
    print_result(&r);

    let r = run_bench("F64 逐行物化迭代", 30, 2, || {
        let s: f64 = (0..fblock.row_count)
            .filter_map(|i| fblock.get(i))
            .filter_map(|v| v.as_f64())
            .sum();
        std::hint::black_box(s);
    });
    print_result(&r);

    // I64 零拷贝迭代 vs 物化
    let iblock = make_i64_block(n);

    let r = run_bench("I64 as_i64_slice 迭代", 100, 5, || {
        let slice = iblock.as_i64_slice().unwrap();
        let s: i64 = slice.iter().sum();
        std::hint::black_box(s);
    });
    print_result(&r);

    let r = run_bench("I64 逐行物化迭代", 30, 2, || {
        let s: i64 = (0..iblock.row_count)
            .filter_map(|i| iblock.get(i))
            .filter_map(|v| v.as_i64())
            .sum();
        std::hint::black_box(s);
    });
    print_result(&r);

    // is_homogeneous 判断（零开销）
    let r = run_bench("is_homogeneous_i64 (零开销)", 1000, 10, || {
        std::hint::black_box(iblock.is_homogeneous_i64());
    });
    print_result(&r);
}

// ─────────────────────── 主入口 ───────────────────────

fn main() {
    println!("╔══════════════════════════════════════════════╗");
    println!("║   PKS-DB 列存引擎性能基准测试               ║");
    println!("╚══════════════════════════════════════════════╝");

    bench_batch_insert();
    bench_aggregation();
    bench_simd_filter();
    bench_zero_copy();
    bench_pax_compact_25col();

    println!("\n✓ 基准测试完成");
}

// ─────────────────────── 5. PaxTable 25列 CompactValue → 二进制 ───────────────────────

fn bench_pax_compact_25col() {
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    use pks_db::storage::pax_backend::PaxTable;
    use pks_db::storage::pks_backend::CompactValue;

    println!("\n=== 5. PaxTable insert_compact_batch (25列×200k, CompactValue直达二进制) ===");

    let n = 200_000;

    // 25 列 schema：c0~c4 I64, c5~c9 F64, c10~c24 String
    let fields: Vec<FieldDef> = (0..25)
        .map(|i| {
            let ft = match i {
                0..=4 => FieldType::I64,
                5..=9 => FieldType::F64,
                _ => FieldType::String,
            };
            FieldDef {
                name: format!("c{}", i),
                field_type: ft,
                ..Default::default()
            }
        })
        .collect();
    let field_types: Vec<FieldType> = fields.iter().map(|f| f.field_type.clone()).collect();
    let entity = EntityDef {
        table_name: "wide25".to_string(),
        fields,
        ..Default::default()
    };

    // 生成 CompactValue 行数据（与 ColumnarTable bench 一致的类型混合）
    let rows: Vec<(i64, Vec<CompactValue>)> = (0..n)
        .map(|i| {
            let values: Vec<CompactValue> = (0..25)
                .map(|col| match col {
                    0..=4 => CompactValue::I64(i as i64 + col as i64),
                    5..=9 => CompactValue::F64(i as f64 * (col as f64 + 1.0) * 0.1),
                    _ => CompactValue::String(format!("v{}_{}", col, i % 100)),
                })
                .collect();
            (i as i64, values)
        })
        .collect();

    let r = run_bench("PaxTable insert_compact_batch (25列×200k)", 5, 1, || {
        let mut table = PaxTable::new(&entity);
        table.insert_compact_batch(rows.clone());
        std::hint::black_box(&mut table);
    });
    print_result(&r);
    let ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 25列 PaxTable compact 吞吐: {:.0} rows/s", ops);

    // ── 物化基准：typed buffer → CompactValue 直达（零 ColumnValue）──
    // 预构建表，只计时 scan_all
    let mut table = PaxTable::new(&entity);
    table.insert_compact_batch(rows.clone());

    let r = run_bench("PaxTable scan_all 物化 (25列×200k)", 5, 1, || {
        let rows_out = table.scan_all();
        std::hint::black_box(rows_out);
    });
    print_result(&r);
    let scan_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 25列物化吞吐: {:.0} rows/s (typed buffer → CompactValue 直达)", scan_ops);

    // 投影扫描（只读 3 列，验证投影裁剪效果）
    let proj_fields: Vec<String> = vec!["c0".into(), "c5".into(), "c10".into()];
    let r = run_bench("PaxTable scan_projected (3列/25×200k)", 5, 1, || {
        let rows_out = table.scan_projected(&proj_fields);
        std::hint::black_box(rows_out);
    });
    print_result(&r);
    let proj_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 3列投影物化吞吐: {:.0} rows/s", proj_ops);

    // ── 隔离诊断：纯构建（含bloom+zonemap）vs 注册成本 ──
    let field_names: Vec<String> = (0..25).map(|i| format!("c{}", i)).collect();
    let block_size = 1024;
    let num_blocks = n / block_size;

    // A. 纯构建（含 bloom + zone_map，无 register）
    let r = run_bench("build_block_only 纯构建 (1024行×195块)", 5, 1, || {
        let mut blocks = Vec::with_capacity(num_blocks);
        let mut rows_iter = rows.clone().into_iter();
        for _ in 0..num_blocks {
            let chunk: Vec<_> = (&mut rows_iter).take(block_size).collect();
            let blk = PaxTable::build_block_only(chunk, &field_names, &field_types);
            blocks.push(blk);
        }
        std::hint::black_box(blocks);
    });
    print_result(&r);
    let build_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 纯构建吞吐: {:.0} rows/s (含bloom+zonemap)", build_ops);

    // B. 全 I64 路径（无 String，bloom 不触发）
    let i64_rows: Vec<(i64, Vec<CompactValue>)> = (0..n)
        .map(|i| {
            let values: Vec<CompactValue> = (0..25)
                .map(|col| CompactValue::I64(i as i64 + col as i64))
                .collect();
            (i as i64, values)
        })
        .collect();

    let r = run_bench("build_block_only 全I64 (1024×195, 无bloom)", 5, 1, || {
        let mut blocks = Vec::with_capacity(num_blocks);
        let mut rows_iter = i64_rows.clone().into_iter();
        for _ in 0..num_blocks {
            let chunk: Vec<_> = (&mut rows_iter).take(block_size).collect();
            let blk = PaxTable::build_block_only(chunk, &field_names, &field_types);
            blocks.push(blk);
        }
        std::hint::black_box(blocks);
    });
    print_result(&r);
    let i64_ops = 1_000_000.0 / r.us_per_op * n as f64;
    println!("  → 全I64构建吞吐: {:.0} rows/s (无bloom)", i64_ops);
    println!("  → bloom 成本系数: {:.2}x", build_ops / i64_ops);
}
