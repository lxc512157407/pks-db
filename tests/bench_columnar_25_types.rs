//! Columnar Store 底层基准：25 种 TypedColumn 全覆盖
//!
//! 直接用 ColumnValue（25+ 变体）构造 ColumnBlock，绕过 CompactValue 漏斗，
//! 测量列存真实构建 + zone_map + encode 性能。
//!
//! 模拟生产路径：数据按块（BLOCK_SIZE=8192）到达，每块 25 列（每种 TypedColumn 各一列），
//! 每列独立构建 ColumnBlock + compute_zone_map_and_encode。

use pks_db::storage::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use std::time::Instant;

/// 25 种 TypedColumn 对应的列名
#[allow(dead_code)]
const TYPE_NAMES: [&str; 25] = [
    "I4",
    "I8",
    "I16",
    "I32",
    "I64",
    "U8",
    "U16",
    "U32",
    "U64",
    "F32",
    "F64",
    "Date",
    "Time",
    "Timestamp",
    "Bool",
    "Str",
    "Bytes",
    "Json",
    "Decimal128",
    "Uuid",
    "IPv4",
    "IPv6",
    "MacAddr",
    "Point",
    "Rect",
];

/// 为第 `col_type` 种类型生成 `n` 行 ColumnValue（确定性伪随机）
fn gen_column(col_type: usize, n: usize, seed: i64) -> Vec<ColumnValue> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let s = seed.wrapping_add(i as i64);
        let h = (s as u64).wrapping_mul(0x9E3779B97F4A7C15);
        let val = match col_type {
            0 => ColumnValue::I4((h & 0xF) as i8 - 8),    // I4: -8~7
            1 => ColumnValue::I8(h as i8),                // I8
            2 => ColumnValue::I16(h as i16),              // I16
            3 => ColumnValue::I32(h as i32),              // I32
            4 => ColumnValue::I64(h as i64),              // I64
            5 => ColumnValue::U8(h as u8),                // U8
            6 => ColumnValue::U16(h as u16),              // U16
            7 => ColumnValue::U32(h as u32),              // U32
            8 => ColumnValue::U64(h),                     // U64
            9 => ColumnValue::F32(h as f32 * 0.001),      // F32
            10 => ColumnValue::F64(h as f64 * 0.001),     // F64
            11 => ColumnValue::Date((h & 0xFFFF) as i32), // Date
            12 => ColumnValue::Time(h as i64),            // Time
            13 => ColumnValue::Timestamp(h as i64),       // Timestamp
            14 => ColumnValue::Bool(h & 1 == 0),          // Bool
            15 => ColumnValue::Str(format!("str_{:x}", h & 0xFFFF)), // Str
            16 => ColumnValue::Bytes(h.to_le_bytes().to_vec()), // Bytes
            17 => ColumnValue::Json(format!(r#"{{"k":{}}}"#, h).into_bytes()), // Json
            18 => ColumnValue::Decimal128(h as i128),     // Decimal128
            19 => ColumnValue::Uuid((h as u128) | ((h as u128) << 64)), // Uuid
            20 => ColumnValue::IPv4(h as u32),            // IPv4
            21 => ColumnValue::IPv6((h as u128) | ((h as u128) << 64)), // IPv6
            22 => ColumnValue::MacAddr(h & 0xFFFFFFFFFFFF), // MacAddr
            23 => ColumnValue::Point(h as f64 * 0.1, h as f64 * 0.2), // Point
            24 => ColumnValue::Rect(
                // Rect
                h as f64 * 0.1,
                h as f64 * 0.2,
                h as f64 * 0.3,
                h as f64 * 0.4,
            ),
            _ => unreachable!(),
        };
        out.push(val);
    }
    out
}

/// 构建 25 个 ColumnBlock（每种类型一个），测量构建 + zone_map + encode 总耗时
fn bench_columnar_25_types(total_rows: usize, label: &str) {
    let num_blocks = (total_rows as u32).div_ceil(BLOCK_SIZE as u32) as usize;
    let mut total_cells = 0usize;

    // 预热：构建第一块（触发 JIT 类优化、内存分配器热身）
    {
        for t in 0..25 {
            let data = gen_column(t, BLOCK_SIZE, 0);
            let mut blk = ColumnBlock::from_slice(&data);
            blk.compute_zone_map_and_encode();
        }
    }

    let start = Instant::now();

    for blk_idx in 0..num_blocks {
        let seed = blk_idx as i64 * 0x100;
        let rows_this_block = BLOCK_SIZE.min(total_rows - blk_idx * BLOCK_SIZE);

        for t in 0..25 {
            let data = gen_column(t, rows_this_block, seed);
            // 生产路径：from_slice 构建 + zone_map + encode
            let mut blk = ColumnBlock::from_slice(&data);
            blk.compute_zone_map_and_encode();
            total_cells += blk.row_count;
        }
    }

    let elapsed = start.elapsed();
    let rate = total_cells as f64 / elapsed.as_secs_f64();

    println!("========================================");
    println!("{label}  {total_rows} 行 × 25 列类型  块大小 {BLOCK_SIZE}");
    println!(
        "  构建 {num_blocks} 块 × 25 列 = {} 个 ColumnBlock",
        num_blocks * 25
    );
    println!("  总单元格: {total_cells}");
    println!("  总耗时:   {:.3}s", elapsed.as_secs_f64());
    println!("  行吞吐:   {rate:.0} rows/s");
    println!(
        "  单块构建: {:.1}μs/块(25列)",
        elapsed.as_micros() as f64 / num_blocks as f64
    );
    println!("========================================");
}

/// 100 万行 × 25 类型（内存安全规模）
#[test]
fn columnar_25_types_1m() {
    bench_columnar_25_types(1_000_000, "25Types-1M");
}

/// 50 万行 × 25 类型（快速验证）
#[test]
fn columnar_25_types_500k() {
    bench_columnar_25_types(500_000, "25Types-500K");
}

/// 单类型深度压测：I64 列（最快的定长类型，作为吞吐上限基准）
#[test]
fn columnar_i64_pure_1m() {
    let total_rows: usize = 1_000_000;
    let num_blocks = (total_rows as u32).div_ceil(BLOCK_SIZE as u32) as usize;
    let mut total = 0usize;

    let start = Instant::now();
    for blk_idx in 0..num_blocks {
        let seed = blk_idx as i64 * 0x100;
        let data = gen_column(4, BLOCK_SIZE, seed); // I64
        let mut blk = ColumnBlock::from_slice(&data);
        blk.compute_zone_map_and_encode();
        total += blk.row_count;
    }
    let elapsed = start.elapsed();
    let rate = total as f64 / elapsed.as_secs_f64();
    println!("========================================");
    println!("I64-Pure  {total_rows} 行（定长上限基准）");
    println!(
        "  总耗时: {:.3}s  吞吐: {rate:.0} rows/s",
        elapsed.as_secs_f64()
    );
    println!("========================================");
}

/// 单类型深度压测：Str 列（VarLenBuffer 改造后的变长类型）
#[test]
fn columnar_str_pure_1m() {
    let total_rows: usize = 1_000_000;
    let num_blocks = (total_rows as u32).div_ceil(BLOCK_SIZE as u32) as usize;
    let mut total = 0usize;

    let start = Instant::now();
    for blk_idx in 0..num_blocks {
        let seed = blk_idx as i64 * 0x100;
        let data = gen_column(15, BLOCK_SIZE, seed); // Str
        let mut blk = ColumnBlock::from_slice(&data);
        blk.compute_zone_map_and_encode();
        total += blk.row_count;
    }
    let elapsed = start.elapsed();
    let rate = total as f64 / elapsed.as_secs_f64();
    println!("========================================");
    println!("Str-Pure(VarLenBuffer)  {total_rows} 行（变长类型基准）");
    println!(
        "  总耗时: {:.3}s  吞吐: {rate:.0} rows/s",
        elapsed.as_secs_f64()
    );
    println!("========================================");
}
