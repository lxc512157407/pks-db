// 测试函数含大量 arrange/assert 分支，cognitive_complexity 阈值 10 对测试过严
#![allow(clippy::cognitive_complexity)]

/// PKS-DB 标准性能基准测试 - 第五部分：并发与混合负载
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Arc;
use std::time::Instant;

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "concurrent_test".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn make_values(i: usize) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(i as i64),
        CompactValue::String(format!("user_{}", i)),
        CompactValue::F64((i as f64 * std::f64::consts::PI) % 1000.0),
    ]
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_05_concurrent -- --ignored，详见 bench.md"]
fn test_benchmark_concurrent() {
    let row_count = 10_000;
    let sep = "=".repeat(70);

    println!("\n{}", sep);
    println!("       并发与混合负载性能测试 ({} 条)", row_count);
    println!("{}", sep);

    // ========== 1. 并发读 (4线程) ==========
    println!("\n【1/5】并发读 (4线程) 测试...");
    {
        let db = Arc::new(BitcaskBackend::open_memory().unwrap());
        db.create_table(&make_entity()).unwrap();
        for i in 0..row_count {
            db.insert_binary("concurrent_test", i as i64, &make_values(i))
                .unwrap();
        }

        let start = Instant::now();
        let mut handles = vec![];
        let chunk = row_count / 4;
        for t in 0..4 {
            let db = Arc::clone(&db);
            handles.push(std::thread::spawn(move || {
                let base = t * chunk;
                for i in base..base + chunk {
                    let _ = db.get("concurrent_test", i as i64).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let read_4 = start.elapsed();
        let read_4_rate = row_count as f64 / read_4.as_secs_f64();
        println!(
            "  4线程读: {:>10}  吞吐: {:>10.0} 条/秒",
            format!("{:.2?}", read_4),
            read_4_rate
        );
    }

    // ========== 2. 并发读 (8线程) ==========
    println!("【2/5】并发读 (8线程) 测试...");
    {
        let db = Arc::new(BitcaskBackend::open_memory().unwrap());
        db.create_table(&make_entity()).unwrap();
        for i in 0..row_count {
            db.insert_binary("concurrent_test", i as i64, &make_values(i))
                .unwrap();
        }

        let start = Instant::now();
        let mut handles = vec![];
        let chunk = row_count / 8;
        for t in 0..8 {
            let db = Arc::clone(&db);
            handles.push(std::thread::spawn(move || {
                let base = t * chunk;
                for i in base..base + chunk {
                    let _ = db.get("concurrent_test", i as i64).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let read_8 = start.elapsed();
        let read_8_rate = row_count as f64 / read_8.as_secs_f64();
        println!(
            "  8线程读: {:>10}  吞吐: {:>10.0} 条/秒",
            format!("{:.2?}", read_8),
            read_8_rate
        );
    }

    // ========== 3. 并发写 (4线程) ==========
    println!("【3/5】并发写 (4线程) 测试...");
    {
        let db = Arc::new(BitcaskBackend::open_memory().unwrap());
        db.create_table(&make_entity()).unwrap();

        let start = Instant::now();
        let mut handles = vec![];
        let chunk = row_count / 4;
        for t in 0..4 {
            let db = Arc::clone(&db);
            handles.push(std::thread::spawn(move || {
                let base = t * chunk;
                for i in base..base + chunk {
                    db.insert_binary("concurrent_test", i as i64, &make_values(i))
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let write_4 = start.elapsed();
        let write_4_rate = row_count as f64 / write_4.as_secs_f64();
        println!(
            "  4线程写: {:>10}  吞吐: {:>10.0} 条/秒",
            format!("{:.2?}", write_4),
            write_4_rate
        );
    }

    // ========== 4. 并发写 (8线程) ==========
    println!("【4/5】并发写 (8线程) 测试...");
    {
        let db = Arc::new(BitcaskBackend::open_memory().unwrap());
        db.create_table(&make_entity()).unwrap();

        let start = Instant::now();
        let mut handles = vec![];
        let chunk = row_count / 8;
        for t in 0..8 {
            let db = Arc::clone(&db);
            handles.push(std::thread::spawn(move || {
                let base = t * chunk;
                for i in base..base + chunk {
                    db.insert_binary("concurrent_test", i as i64, &make_values(i))
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let write_8 = start.elapsed();
        let write_8_rate = row_count as f64 / write_8.as_secs_f64();
        println!(
            "  8线程写: {:>10}  吞吐: {:>10.0} 条/秒",
            format!("{:.2?}", write_8),
            write_8_rate
        );
    }

    // ========== 5. 混合读写 (70%读 + 30%写) ==========
    println!("【5/5】混合读写 (70%读 + 30%写, 4线程) 测试...");
    {
        let db = Arc::new(BitcaskBackend::open_memory().unwrap());
        db.create_table(&make_entity()).unwrap();
        for i in 0..5_000 {
            db.insert_binary("concurrent_test", i as i64, &make_values(i))
                .unwrap();
        }

        let total_ops = 10_000;
        let start = Instant::now();
        let mut handles = vec![];
        let ops_per_thread = total_ops / 4;
        for t in 0..4 {
            let db = Arc::clone(&db);
            handles.push(std::thread::spawn(move || {
                let mut reads = 0u64;
                let mut writes = 0u64;
                for i in 0..ops_per_thread {
                    if i % 10 < 7 {
                        let key = ((t * ops_per_thread + i) % 5_000) as i64;
                        let _ = db.get("concurrent_test", key);
                        reads += 1;
                    } else {
                        let key = (5_000 + t * ops_per_thread + i) as i64;
                        let _ =
                            db.insert_binary("concurrent_test", key, &make_values(key as usize));
                        writes += 1;
                    }
                }
                (reads, writes)
            }));
        }
        let mut total_reads = 0u64;
        let mut total_writes = 0u64;
        for h in handles {
            let (r, w) = h.join().unwrap();
            total_reads += r;
            total_writes += w;
        }
        let mixed_time = start.elapsed();
        let mixed_rate = total_ops as f64 / mixed_time.as_secs_f64();
        println!(
            "  混合读写: {:>10}  吞吐: {:>10.0} ops/s  读:{} 写:{}",
            format!("{:.2?}", mixed_time),
            mixed_rate,
            total_reads,
            total_writes
        );
    }

    println!("\n{}", sep);
}
