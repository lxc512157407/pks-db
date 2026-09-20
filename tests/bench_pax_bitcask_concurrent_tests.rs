//! 多线程并发写入基准——验证 PaxBackend(bitcask热区) 多核扩展性
//!
//! 对比：
//! - PaxBackend 去掉 Mutex 后的多线程写入
//! - BitcaskBackend 纯行存多线程写入（基线）
//!
//! 测试 1/2/4/8 线程下的吞吐，观察是否线性扩展。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Arc;
use std::time::Instant;

const ROWS_PER_THREAD: usize = 50_000; // 160万总数据量，避免内存压力
const BATCH_SIZE: usize = 5_000; // 中等 batch：兼顾批量效率和 cache 局部性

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

fn bench_concurrent_insert_pax(num_threads: usize) -> f64 {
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

    // 抽查
    let row = StorageBackend::get(&*db, "bench", 42).expect("查询失败");
    assert!(row.is_some(), "key=42 应存在");

    println!(
        "  PAX+bitcask  {}线程: {:.3}s  {rate:.0} ops/s  (总 {total} 行)",
        num_threads,
        elapsed.as_secs_f64()
    );
    rate
}

fn bench_concurrent_insert_bitcask(num_threads: usize) -> f64 {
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

    let row = StorageBackend::get(&*db, "bench", 42).expect("查询失败");
    assert!(row.is_some(), "key=42 应存在");

    println!(
        "  Bitcask      {}线程: {:.3}s  {rate:.0} ops/s  (总 {total} 行)",
        num_threads,
        elapsed.as_secs_f64()
    );
    rate
}

#[test]
fn bench_concurrent_scaling() {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    println!("\n========================================");
    println!("多线程并发写入基准 (逻辑核数={cores})");
    println!("每线程 {ROWS_PER_THREAD} 行, batch={BATCH_SIZE}, 20列");
    println!("========================================\n");

    let thread_counts: Vec<usize> = match cores {
        1 => vec![1],
        2 => vec![1, 2],
        n => {
            let mut v = vec![1, 2];
            let mut t = 4;
            while t <= n {
                v.push(t);
                t *= 2;
            }
            v
        }
    };

    println!("--- PAX+bitcask 多线程写入 ---");
    let mut pax_rates = Vec::new();
    for &nt in &thread_counts {
        let rate = bench_concurrent_insert_pax(nt);
        pax_rates.push((nt, rate));
    }

    println!("\n--- Bitcask 多线程写入（基线）---");
    let mut bc_rates = Vec::new();
    for &nt in &thread_counts {
        let rate = bench_concurrent_insert_bitcask(nt);
        bc_rates.push((nt, rate));
    }

    println!("\n--- 扩展性汇总 ---");
    println!("线程数 | PAX+bitcask ops/s | Bitcask ops/s | PAX/BC 比值");
    println!("-------|-------------------|---------------|------------");
    for (i, &nt) in thread_counts.iter().enumerate() {
        let pr = pax_rates[i].1;
        let br = bc_rates[i].1;
        println!("{nt:6} | {pr:>17.0} | {br:>13.0} | {:.2}x", pr / br);
    }

    println!("\n--- 线性扩展比（相对单线程）---");
    if pax_rates.len() > 1 {
        let base = pax_rates[0].1;
        println!("线程数 | PAX 加速比 | Bitcask 加速比");
        for (i, &nt) in thread_counts.iter().enumerate() {
            let ps = pax_rates[i].1 / base;
            let bs = bc_rates[i].1 / bc_rates[0].1;
            println!("{nt:6} | {ps:>10.2}x | {bs:>14.2}x");
        }
    }

    println!("\n========================================\n");
}
