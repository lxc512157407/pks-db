//! 列存直写 vs 行写热区 benchmark
//!
//! 三路对比：
//! 1. PaxBackend → bitcask 行写（insert_many_binary，落热区）
//! 2. PaxBackend → pax 列存直写（insert_compact_batch，跳过 bitcask）
//! 3. BitcaskBackend 纯行写基线
//!
//! 同样 20 列 × 总 160 万行，batch=5000。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pax_backend::{PaxBackend, PaxTable};
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Arc;
use std::time::Instant;

const ROWS_PER_THREAD: usize = 100_000;
const BATCH_SIZE: usize = 10_000;

fn make_entity(name: &str) -> EntityDef {
    let fields = vec![
        ("id", FieldType::I64, true),
        ("user_id", FieldType::I64, false),
        ("age", FieldType::I64, false),
        ("score", FieldType::F64, false),
        ("price", FieldType::F64, false),
        ("balance", FieldType::I64, false),
        ("quantity", FieldType::I64, false),
        ("rating", FieldType::F64, false),
        ("weight", FieldType::I64, false),
        ("is_active", FieldType::Bool, false),
        ("is_vip", FieldType::Bool, false),
        ("status", FieldType::String, false),
        ("name", FieldType::String, false),
        ("email", FieldType::String, false),
        ("city", FieldType::String, false),
        ("country", FieldType::String, false),
        ("category", FieldType::String, false),
        ("device", FieldType::String, false),
        ("created_date", FieldType::String, false),
        ("signature", FieldType::String, false),
    ];
    EntityDef {
        table_name: name.into(),
        cluster_by: None,
        fields: fields
            .into_iter()
            .map(|(name, ft, pk)| FieldDef {
                name: name.into(),
                field_type: ft,
                primary_key: pk,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn gen_batch(thread_id: usize, batch_idx: usize) -> Vec<(i64, Vec<CompactValue>)> {
    let offset = thread_id as i64 * 1_000_000_000 + batch_idx as i64 * BATCH_SIZE as i64;
    let mut rows = Vec::with_capacity(BATCH_SIZE);
    for i in 0..BATCH_SIZE {
        let seq = offset + i as i64;
        let h = (seq as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
        rows.push((
            seq,
            vec![
                CompactValue::I64(seq),
                CompactValue::I64(h ^ 0xA5A5),
                CompactValue::I64(h >> 8 & 0x7F),
                CompactValue::F64((h as f64) * 0.001),
                CompactValue::F64(((h >> 16) as f64) * 0.01),
                CompactValue::I64(h & 0xFFFF),
                CompactValue::I64(h >> 4 & 0x3FF),
                CompactValue::F64(((h >> 12) as f64) * 0.1),
                CompactValue::I64(h >> 20 & 0xFFFFF),
                CompactValue::Bool(h & 1 == 0),
                CompactValue::Bool(h & 2 == 0),
                CompactValue::String(format!("status_{}", h % 5)),
                CompactValue::String(format!("user_{seq}")),
                CompactValue::String(format!("u{}@m.io", seq)),
                CompactValue::String(format!("city_{}", h % 50)),
                CompactValue::String(format!("CT_{}", h % 10)),
                CompactValue::String(format!("cat_{}", h % 8)),
                CompactValue::String(format!("dev_{}", h % 3)),
                CompactValue::String(format!("2024-{:02}-{:02}", h % 12 + 1, h % 28 + 1)),
                CompactValue::String(format!("sig_{:x}", h)),
            ],
        ));
    }
    rows
}

/// 路径1: PaxBackend → bitcask 行写热区
fn bench_pax_bitcask_row_write(num_threads: usize) -> f64 {
    let db = Arc::new(PaxBackend::new());
    StorageBackend::create_table(&*db, &make_entity("bench")).expect("建表失败");

    let start = Instant::now();
    let mut handles = Vec::new();
    for tid in 0..num_threads {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            for batch_idx in 0..(ROWS_PER_THREAD / BATCH_SIZE) {
                let batch = gen_batch(tid, batch_idx);
                let refs: Vec<(i64, &[CompactValue])> =
                    batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
                StorageBackend::insert_many_binary(&*db, "bench", &refs).expect("插入失败");
            }
        }));
    }
    for h in handles {
        h.join().expect("线程 panic");
    }
    let elapsed = start.elapsed();
    let total = num_threads * ROWS_PER_THREAD;
    let rate = total as f64 / elapsed.as_secs_f64();
    println!(
        "  [行写bitcask] {}线程: {:.3}s  {rate:.0} ops/s",
        num_threads,
        elapsed.as_secs_f64()
    );
    rate
}

/// 路径2: 列存直写（每个线程独立 PaxTable，零锁竞争，测真实列写 CPU 性能）
fn bench_pax_column_direct_write(num_threads: usize) -> f64 {
    let entity = make_entity("bench");

    let start = Instant::now();
    let mut handles = Vec::new();
    for tid in 0..num_threads {
        let entity = entity.clone();
        handles.push(std::thread::spawn(move || {
            let mut table = PaxTable::new(&entity);
            for batch_idx in 0..(ROWS_PER_THREAD / BATCH_SIZE) {
                let batch = gen_batch(tid, batch_idx);
                table.insert_compact_batch(batch);
            }
        }));
    }
    for h in handles {
        h.join().expect("线程 panic");
    }
    let elapsed = start.elapsed();
    let total = num_threads * ROWS_PER_THREAD;
    let rate = total as f64 / elapsed.as_secs_f64();
    println!(
        "  [列存直写]   {}线程: {:.3}s  {rate:.0} ops/s",
        num_threads,
        elapsed.as_secs_f64()
    );
    rate
}

/// 路径3: BitcaskBackend 纯行写基线
fn bench_bitcask_baseline(num_threads: usize) -> f64 {
    let db = Arc::new(BitcaskBackend::open_memory().unwrap());
    StorageBackend::create_table(&*db, &make_entity("bench")).expect("建表失败");

    let start = Instant::now();
    let mut handles = Vec::new();
    for tid in 0..num_threads {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            for batch_idx in 0..(ROWS_PER_THREAD / BATCH_SIZE) {
                let batch = gen_batch(tid, batch_idx);
                let refs: Vec<(i64, &[CompactValue])> =
                    batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
                StorageBackend::insert_many_binary(&*db, "bench", &refs).expect("插入失败");
            }
        }));
    }
    for h in handles {
        h.join().expect("线程 panic");
    }
    let elapsed = start.elapsed();
    let total = num_threads * ROWS_PER_THREAD;
    let rate = total as f64 / elapsed.as_secs_f64();
    println!(
        "  [BC基线]     {}线程: {:.3}s  {rate:.0} ops/s",
        num_threads,
        elapsed.as_secs_f64()
    );
    rate
}

#[test]
fn bench_column_vs_row_write() {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    println!("\n========================================");
    println!("列存直写 vs 行写热区 benchmark (逻辑核数={cores})");
    println!("每线程 {ROWS_PER_THREAD} 行, batch={BATCH_SIZE}, 20列");
    println!("========================================\n");

    println!("--- 单线程 ---");
    let pax_row_1 = bench_pax_bitcask_row_write(1);
    let pax_col_1 = bench_pax_column_direct_write(1);
    let bc_1 = bench_bitcask_baseline(1);

    let mut results: Vec<(usize, f64, f64, f64)> = vec![(1, pax_row_1, pax_col_1, bc_1)];

    // 多线程
    let thread_counts: Vec<usize> = match cores {
        1 => vec![],
        2 => vec![2],
        n => {
            let mut v = vec![2];
            let mut t = 4;
            while t <= n {
                v.push(t);
                t *= 2;
            }
            v
        }
    };

    for &tc in &thread_counts {
        println!("\n--- {tc} 线程 ---");
        let r1 = bench_pax_bitcask_row_write(tc);
        let r2 = bench_pax_column_direct_write(tc);
        let r3 = bench_bitcask_baseline(tc);
        results.push((tc, r1, r2, r3));
    }

    // 汇总表
    println!("\n========================================");
    println!("汇总结果");
    println!("========================================");
    println!(
        "{:<8} {:>16} {:>16} {:>16} {:>12}",
        "线程数", "行写bitcask", "列存直写", "BC基线", "列存/行写"
    );
    println!("{:-<72}", "");
    for (tc, row, col, bc) in &results {
        let ratio = col / row;
        println!(
            "{:<8} {:>13.0} ops {:>13.0} ops {:>13.0} ops {:>10.2}x",
            tc, row, col, bc, ratio
        );
    }

    println!("\n--- 线性扩展比（相对单线程）---");
    println!(
        "{:<8} {:>12} {:>12} {:>12}",
        "线程数", "行写扩展", "列存扩展", "BC扩展"
    );
    println!("{:-<48}", "");
    let (_, r1, c1, b1) = results[0];
    for (tc, row, col, bc) in &results {
        println!(
            "{:<8} {:>10.2}x {:>10.2}x {:>10.2}x",
            tc,
            *row / r1,
            *col / c1,
            *bc / b1
        );
    }
    println!("\n========================================\n");
}
