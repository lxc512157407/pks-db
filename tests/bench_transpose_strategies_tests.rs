#![allow(clippy::cognitive_complexity)]
//! 转置优化方案对比
//!
//! CompactValue = 32 字节 enum，1024行×20列 = 640KB，撑爆 L2 cache。
//! 对比三种构建路径，找出最优解。
//!
//! 方案 A（当前生产）：两遍——先转置成 Vec<Vec<CompactValue>>，再逐列解码
//! 方案 B（按列扫描）：20 次扫描 rows，每次只取一列直接填 typed buffer（跳过转置中间态）
//! 方案 C（一遍扫描）：单遍读 rows，同时填所有列的 typed buffer（无中间态，但跨列写）

use pks_db::storage::columnar_store::BLOCK_SIZE;
use pks_db::storage::pks_backend::CompactValue;
use std::time::{Duration, Instant};

fn gen_batch(offset: i64, n: usize) -> Vec<(i64, Vec<CompactValue>)> {
    let mut rows = Vec::with_capacity(n);
    for i in 0..n as i64 {
        let seq = offset + i;
        let h = (seq as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
        let mut vals = Vec::with_capacity(20);
        for _ in 0..10 {
            vals.push(CompactValue::I64(h ^ seq));
        }
        for _ in 0..10 {
            vals.push(CompactValue::F64(h as f64 * 0.001));
        }
        rows.push((seq, vals));
    }
    rows
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

#[test]
fn bench_transpose_strategies() {
    let total_blocks = 100;
    let chunks: Vec<_> = (0..total_blocks)
        .map(|i| gen_batch(i as i64 * BLOCK_SIZE as i64, BLOCK_SIZE))
        .collect();
    let sep = "=".repeat(64);

    // 确认 CompactValue 实际大小
    let cv_size = std::mem::size_of::<CompactValue>();
    let block_bytes = BLOCK_SIZE * 20 * cv_size;
    println!("\n{sep}");
    println!("转置优化对比（CompactValue={cv_size}B, block={BLOCK_SIZE}行×20列={block_bytes}B）");
    println!(
        "  block 数据量 vs L2(256KB): {} L2",
        block_bytes as f64 / 256_000.0
    );
    println!("{sep}\n");

    // ===== 方案 A：两遍（转置 + 解码）—— 当前生产路径 =====
    let mut t_a = Duration::ZERO;
    for chunk in &chunks {
        let n = chunk.len();
        let t = Instant::now();
        // pass 1: 转置
        let mut cols: Vec<Vec<CompactValue>> = (0..20).map(|_| Vec::with_capacity(n)).collect();
        for (_, cvs) in chunk {
            for (i, cv) in cvs.iter().enumerate() {
                if i < 20 {
                    cols[i].push(cv.clone());
                }
            }
        }
        // pass 2: 逐列解码
        for (col_idx, col) in cols.iter().enumerate().take(20) {
            if col_idx < 10 {
                let mut buf = Vec::with_capacity(n);
                for v in col {
                    if let CompactValue::I64(x) = v {
                        buf.push(*x);
                    } else {
                        buf.push(0);
                    }
                }
                std::hint::black_box(buf);
            } else {
                let mut buf = Vec::with_capacity(n);
                for v in col {
                    if let CompactValue::F64(x) = v {
                        buf.push(*x);
                    } else {
                        buf.push(0.0);
                    }
                }
                std::hint::black_box(buf);
            }
        }
        t_a += t.elapsed();
    }
    println!(
        "A. 两遍(转置+解码) 当前: {:>7.0} µs  ({:.1} µs/block)",
        us(t_a),
        us(t_a) / total_blocks as f64
    );

    // ===== 方案 B：按列扫描（20 次，跳过转置中间态）=====
    let mut t_b = Duration::ZERO;
    for chunk in &chunks {
        let n = chunk.len();
        let t = Instant::now();
        for col_idx in 0..20 {
            if col_idx < 10 {
                let mut buf = Vec::with_capacity(n);
                for (_, cvs) in chunk {
                    if let CompactValue::I64(x) = &cvs[col_idx] {
                        buf.push(*x);
                    } else {
                        buf.push(0);
                    }
                }
                std::hint::black_box(buf);
            } else {
                let mut buf = Vec::with_capacity(n);
                for (_, cvs) in chunk {
                    if let CompactValue::F64(x) = &cvs[col_idx] {
                        buf.push(*x);
                    } else {
                        buf.push(0.0);
                    }
                }
                std::hint::black_box(buf);
            }
        }
        t_b += t.elapsed();
    }
    println!(
        "B. 按列扫描(20次,无转置): {:>7.0} µs  ({:.1} µs/block)",
        us(t_b),
        us(t_b) / total_blocks as f64
    );

    // ===== 方案 C：一遍扫描（同时填所有列 typed buffer）=====
    let mut t_c = Duration::ZERO;
    for chunk in &chunks {
        let n = chunk.len();
        let t = Instant::now();
        let mut col_i64: Vec<Vec<i64>> = (0..10).map(|_| Vec::with_capacity(n)).collect();
        let mut col_f64: Vec<Vec<f64>> = (0..10).map(|_| Vec::with_capacity(n)).collect();
        for (_, cvs) in chunk {
            for col_idx in 0..10 {
                if let CompactValue::I64(x) = &cvs[col_idx] {
                    col_i64[col_idx].push(*x);
                } else {
                    col_i64[col_idx].push(0);
                }
                if let CompactValue::F64(x) = &cvs[col_idx + 10] {
                    col_f64[col_idx].push(*x);
                } else {
                    col_f64[col_idx].push(0.0);
                }
            }
        }
        t_c += t.elapsed();
        std::hint::black_box((col_i64, col_f64));
    }
    println!(
        "C. 一遍扫描(直填typed):  {:>7.0} µs  ({:.1} µs/block)",
        us(t_c),
        us(t_c) / total_blocks as f64
    );

    // ===== 汇总 =====
    println!("\n--- 对比 ---");
    println!(
        "  A(当前)     : {:.1} µs/block",
        us(t_a) / total_blocks as f64
    );
    println!(
        "  B(按列扫描) : {:.1} µs/block  ({:.2}x vs A)",
        us(t_b) / total_blocks as f64,
        us(t_a) / us(t_b)
    );
    println!(
        "  C(一遍扫描) : {:.1} µs/block  ({:.2}x vs A)",
        us(t_c) / total_blocks as f64,
        us(t_a) / us(t_c)
    );

    println!("\n{sep}\n");
}
