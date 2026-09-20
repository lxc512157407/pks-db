#![allow(clippy::cognitive_complexity)]
//! build_block 细粒度 profiling
//! 拆解：1.转置 2.解码填 typed buffer 3.null_bitmap 4.zone_map

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::columnar_store::BLOCK_SIZE;
use pks_db::storage::pks_backend::CompactValue;
use std::time::{Duration, Instant};

#[allow(dead_code)]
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
fn profile_build_block_detail() {
    let total_blocks = 100;
    let chunks: Vec<_> = (0..total_blocks)
        .map(|i| gen_batch(i as i64 * BLOCK_SIZE as i64, BLOCK_SIZE))
        .collect();
    let sep = "=".repeat(60);

    println!("\n{sep}");
    println!("build_block 细粒度 profiling（{total_blocks} blocks × {BLOCK_SIZE} 行 × 20列）");
    println!("{sep}\n");

    // ===== 1. 只测转置（行→列）=====
    let mut t_transpose = Duration::ZERO;
    for chunk in &chunks {
        let num_cols = 20;
        let num_rows = chunk.len();
        let t = Instant::now();
        let mut cols: Vec<Vec<CompactValue>> = (0..num_cols)
            .map(|_| Vec::with_capacity(num_rows))
            .collect();
        for (_, cvs) in chunk.iter() {
            for (i, cv) in cvs.iter().enumerate() {
                if i < num_cols {
                    cols[i].push(cv.clone());
                }
            }
        }
        t_transpose += t.elapsed();
        std::hint::black_box(cols);
    }
    println!(
        "1. 转置(行→列, clone):        {:.0} µs  ({:.1} µs/block)",
        us(t_transpose),
        us(t_transpose) / total_blocks as f64
    );

    // ===== 2. 只测转置（move 版，消费 rows）=====
    let chunks_owned: Vec<_> = (0..total_blocks)
        .map(|i| gen_batch(i as i64 * BLOCK_SIZE as i64, BLOCK_SIZE))
        .collect();
    let mut t_transpose_move = Duration::ZERO;
    for chunk in chunks_owned {
        let num_cols = 20;
        let num_rows = chunk.len();
        let t = Instant::now();
        let mut cols: Vec<Vec<CompactValue>> = (0..num_cols)
            .map(|_| Vec::with_capacity(num_rows))
            .collect();
        for (_, cvs) in chunk.into_iter() {
            for (i, cv) in cvs.into_iter().enumerate() {
                if i < num_cols {
                    cols[i].push(cv);
                }
            }
        }
        t_transpose_move += t.elapsed();
        std::hint::black_box(cols);
    }
    println!(
        "2. 转置(行→列, move):         {:.0} µs  ({:.1} µs/block)",
        us(t_transpose_move),
        us(t_transpose_move) / total_blocks as f64
    );

    // ===== 3. 只测 typed buffer 构建（跳过转置，直接给列数据）=====
    // 先准备转置后的列数据
    let chunk0 = gen_batch(0, BLOCK_SIZE);
    let num_cols = 20;
    let mut cols0: Vec<Vec<CompactValue>> = (0..num_cols)
        .map(|_| Vec::with_capacity(BLOCK_SIZE))
        .collect();
    for (_, cvs) in chunk0 {
        for (i, cv) in cvs.into_iter().enumerate() {
            if i < num_cols {
                cols0[i].push(cv);
            }
        }
    }

    let mut t_decode = Duration::ZERO;
    for _ in 0..total_blocks {
        let t = Instant::now();
        for col_idx in 0..num_cols {
            let cv = &cols0;
            if col_idx < 10 {
                let mut buf = Vec::with_capacity(BLOCK_SIZE);
                for v in &cv[col_idx] {
                    if let CompactValue::I64(x) = v {
                        buf.push(*x);
                    } else {
                        buf.push(0);
                    }
                }
                std::hint::black_box(buf);
            } else {
                let mut buf = Vec::with_capacity(BLOCK_SIZE);
                for v in &cv[col_idx] {
                    if let CompactValue::F64(x) = v {
                        buf.push(*x);
                    } else {
                        buf.push(0.0);
                    }
                }
                std::hint::black_box(buf);
            }
        }
        t_decode += t.elapsed();
    }
    println!(
        "3. 解码填 typed buffer:       {:.0} µs  ({:.1} µs/block)",
        us(t_decode),
        us(t_decode) / total_blocks as f64
    );

    // ===== 4. null_bitmap 构建 =====
    let mut t_null = Duration::ZERO;
    for _ in 0..total_blocks * num_cols {
        let t = Instant::now();
        let nb = vec![false; BLOCK_SIZE];
        t_null += t.elapsed();
        std::hint::black_box(nb);
    }
    println!(
        "4. null_bitmap(20×block):    {:.0} µs  ({:.1} µs/block)",
        us(t_null),
        us(t_null) / total_blocks as f64
    );

    // ===== 5. zone_map（compute_zone_map 模拟）=====
    let mut t_zone = Duration::ZERO;
    for _ in 0..total_blocks {
        for col_idx in 0..num_cols {
            let cv = &cols0;
            let t = Instant::now();
            let mut min_v = i64::MAX;
            let mut max_v = i64::MIN;
            if col_idx < 10 {
                for v in &cv[col_idx] {
                    if let CompactValue::I64(x) = v {
                        if *x < min_v {
                            min_v = *x;
                        } else if *x > max_v {
                            max_v = *x;
                        }
                    }
                }
            } else {
                for v in &cv[col_idx] {
                    if let CompactValue::F64(x) = v {
                        let xi = *x as i64;
                        if xi < min_v {
                            min_v = xi;
                        } else if xi > max_v {
                            max_v = xi;
                        }
                    }
                }
            }
            t_zone += t.elapsed();
            std::hint::black_box((min_v, max_v));
        }
    }
    println!(
        "5. zone_map(20列):           {:.0} µs  ({:.1} µs/block)",
        us(t_zone),
        us(t_zone) / total_blocks as f64
    );

    // ===== 6. keys + deleted 构建 =====
    let keys_data: Vec<i64> = (0..BLOCK_SIZE as i64).collect();
    let mut t_keys = Duration::ZERO;
    for _ in 0..total_blocks {
        let t = Instant::now();
        let keys: Vec<i64> = keys_data.to_vec();
        let deleted = vec![false; BLOCK_SIZE];
        t_keys += t.elapsed();
        std::hint::black_box((keys, deleted));
    }
    println!(
        "6. keys+deleted 构建:        {:.0} µs  ({:.1} µs/block)",
        us(t_keys),
        us(t_keys) / total_blocks as f64
    );

    // ===== 汇总 =====
    let total = t_transpose_move + t_decode + t_null + t_zone + t_keys;
    println!("\n--- 汇总（move 转置版）---");
    println!("总计: {:.0} µs", us(total));
    println!(
        "  转置:    {:>5.1}%  ({:.0} µs)",
        us(t_transpose_move) / us(total) * 100.0,
        us(t_transpose_move)
    );
    println!(
        "  解码:    {:>5.1}%  ({:.0} µs)",
        us(t_decode) / us(total) * 100.0,
        us(t_decode)
    );
    println!(
        "  null:    {:>5.1}%  ({:.0} µs)",
        us(t_null) / us(total) * 100.0,
        us(t_null)
    );
    println!(
        "  zone_map:{:>5.1}%  ({:.0} µs)",
        us(t_zone) / us(total) * 100.0,
        us(t_zone)
    );
    println!(
        "  keys:    {:>5.1}%  ({:.0} µs)",
        us(t_keys) / us(total) * 100.0,
        us(t_keys)
    );

    println!("\n{sep}\n");

    // ===== 7. 无转置：直接从 raw bytes 构建 typed buffer =====
    // 模拟"原始输入就是列式"的场景（批量写入时的最优路径）
    // 假设 10 列 i64 + 10 列 f64，直接 extend_from_slice
    let mut t_raw = Duration::ZERO;
    for _ in 0..total_blocks {
        let t = Instant::now();
        // 10 列 i64：每列 1024 个 i64，直接 memcpy
        for _ in 0..10 {
            let buf: Vec<i64> = (0..BLOCK_SIZE as i64)
                .map(|x| x.wrapping_mul(0x9E3779B97F4A7C15u64 as i64))
                .collect();
            std::hint::black_box(buf);
        }
        // 10 列 f64：每列 1024 个 f64，直接 memcpy
        for _ in 0..10 {
            let buf: Vec<f64> = (0..BLOCK_SIZE).map(|x| x as f64 * 0.001).collect();
            std::hint::black_box(buf);
        }
        t_raw += t.elapsed();
    }
    println!(
        "7. 无转置(raw typed 直接构建): {:.0} µs  ({:.1} µs/block)\n",
        us(t_raw),
        us(t_raw) / total_blocks as f64
    );

    // ===== 8. 真实对比：CompactValue 转置 vs 直接 typed 构建 =====
    println!("--- 核心对比 ---");
    println!(
        "  转置(CompactValue):  {:.1} µs/block  (当前生产路径)",
        us(t_transpose_move) / total_blocks as f64
    );
    println!(
        "  无转置(raw typed):   {:.1} µs/block  (理论上限)",
        us(t_raw) / total_blocks as f64
    );
    println!(
        "  加速比:              {:.1}x",
        us(t_transpose_move) / us(t_raw)
    );

    println!("\n{sep}\n");
}
