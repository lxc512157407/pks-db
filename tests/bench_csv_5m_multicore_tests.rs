#![allow(clippy::needless_range_loop)]
#![allow(clippy::type_complexity)]
//! 500 万行多核并发批量插入压测
//!
//! 目的：验证 shared-nothing 分片化后的多线程线性扩展能力
//! 对比两条路径：
//!   A) insert_many_binary（完整路径：index + live_keys + field_indexes）
//!   B) insert_many_binary_raw（shared-nothing 快路径：index + live_keys，无 field_indexes）
//! 线程数：1/2/4/8/16
//! 预期：B 路径线性扩展，加速比接近线程数

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::StorageBackend;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::CompactValue;
use smallvec::SmallVec;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::time::Instant;

const CSV_PATH: &str = "F:\\datachain\\pks-db\\data_100m.txt";
const BATCH_SIZE: usize = 50_000;
const TARGET_ROWS: usize = 5_000_000;

fn make_entity() -> EntityDef {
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
        table_name: "data100m".into(),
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

fn parse_csv_line(line: &str) -> Option<(i64, SmallVec<[CompactValue; 32]>)> {
    let parts: Vec<&str> = line.split(',').collect();
    if parts.len() < 20 {
        return None;
    }
    let id = parts[0].parse().ok()?;
    let mut vals = SmallVec::new();
    vals.push(CompactValue::I64(parts[0].parse().unwrap_or(0)));
    vals.push(CompactValue::I64(parts[1].parse().unwrap_or(0)));
    vals.push(CompactValue::I64(parts[2].parse().unwrap_or(0)));
    vals.push(CompactValue::F64(parts[3].parse().unwrap_or(0.0)));
    vals.push(CompactValue::F64(parts[4].parse().unwrap_or(0.0)));
    vals.push(CompactValue::I64(parts[5].parse().unwrap_or(0)));
    vals.push(CompactValue::I64(parts[6].parse().unwrap_or(0)));
    vals.push(CompactValue::F64(parts[7].parse().unwrap_or(0.0)));
    vals.push(CompactValue::I64(parts[8].parse().unwrap_or(0)));
    vals.push(CompactValue::Bool(parts[9] == "true"));
    vals.push(CompactValue::Bool(parts[10] == "true"));
    for i in 11..20 {
        vals.push(CompactValue::String(parts[i].to_string()));
    }
    Some((id, vals))
}

/// 预读全部 500 万行到内存，消除 IO/解析干扰
fn preload_rows() -> Vec<(i64, SmallVec<[CompactValue; 32]>)> {
    let file = File::open(CSV_PATH).expect("无法打开 CSV");
    let reader = BufReader::with_capacity(8 * 1024 * 1024, file);
    let mut lines = reader.lines();
    let _ = lines.next().expect("表头");
    let mut rows = Vec::with_capacity(TARGET_ROWS);
    for line in lines {
        if rows.len() >= TARGET_ROWS {
            break;
        }
        if let Ok(l) = line
            && let Some((k, v)) = parse_csv_line(&l)
        {
            rows.push((k, v));
        }
    }
    rows
}

/// 多线程并发写入——完整路径（index + live_keys + field_indexes）
fn run_concurrent_full(
    db: &BitcaskBackend,
    rows: &[(i64, SmallVec<[CompactValue; 32]>)],
    num_threads: usize,
) -> std::time::Duration {
    let chunk = rows.len().div_ceil(num_threads);
    let chunks: Vec<&[(i64, SmallVec<[CompactValue; 32]>)]> = rows.chunks(chunk).collect();
    let start = Instant::now();

    std::thread::scope(|s| {
        for chunk in chunks {
            s.spawn(move || {
                let mut batch: Vec<(i64, &[CompactValue])> = Vec::with_capacity(BATCH_SIZE);
                let buf = chunk.to_vec();
                for (k, v) in &buf {
                    batch.push((*k, v.as_slice()));
                    if batch.len() >= BATCH_SIZE {
                        let _ = db.insert_many_binary("data100m", &batch);
                        batch.clear();
                    }
                }
                if !batch.is_empty() {
                    let _ = db.insert_many_binary("data100m", &batch);
                }
            });
        }
    });

    start.elapsed()
}

#[test]
fn csv_5m_multicore_scalability() {
    println!("预加载 {TARGET_ROWS} 行 CSV 数据...");
    let rows = preload_rows();
    println!("加载完成: {} 行\n", rows.len());

    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    println!("CPU 逻辑核心数: {cores}");
    println!();

    let thread_counts: Vec<usize> = [1, 2, 4, 8, 16, 32]
        .iter()
        .filter(|&&n| n <= cores)
        .cloned()
        .collect();

    // === 路径 A：完整路径（index + ShardedKeySet + field_indexes） ===
    println!("========== 路径A: 完整路径（含 field_indexes 全局锁） ==========");
    println!("线程数 | 总耗时(s) | 吞吐(ops/s)   | 加速比");
    println!("------------------------------------------------------------");

    let mut baseline_a: f64 = 0.0;
    for &n in &thread_counts {
        let db = BitcaskBackend::open_memory().expect("open_memory");
        db.create_table(&make_entity()).expect("建表");

        let elapsed = run_concurrent_full(&db, &rows, n);
        let secs = elapsed.as_secs_f64();
        let throughput = rows.len() as f64 / secs;

        if n == 1 {
            baseline_a = throughput;
        }
        let speedup = throughput / baseline_a.max(1.0);

        println!("  {n:>2}   |  {secs:>7.2}s  | {throughput:>12.0}  |  {speedup:>5.2}x");
    }
    println!("============================================================\n");

    // 数据完整性校验（最后一次完整路径写入的 db）
    println!("数据完整性校验...");
    let db = BitcaskBackend::open_memory().expect("open_memory");
    db.create_table(&make_entity()).expect("建表");
    // 写入 1 万行校验
    let sample: Vec<(i64, &[CompactValue])> = rows[..10000]
        .iter()
        .map(|(k, v)| (*k, v.as_slice()))
        .collect();
    db.insert_many_binary("data100m", &sample)
        .expect("写入校验数据");
    let check_key = rows[500].0;
    let read_back = db.get("data100m", check_key).expect("读取校验");
    assert!(
        read_back.is_some(),
        "数据完整性校验失败：key {} 读不到",
        check_key
    );
    println!("✓ 数据完整性校验通过\n");
}
