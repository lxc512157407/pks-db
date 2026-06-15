use emdb::Emdb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::time::Instant;

fn bench_emdb_insert(row_count: usize) -> (std::time::Duration, f64) {
    let db = Emdb::open_in_memory();

    let start = Instant::now();
    for i in 0..row_count {
        db.insert(format!("bench_{}", i), format!("user_{}", i))
            .unwrap();
    }
    let duration = start.elapsed();
    let rate = row_count as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_emdb_get(row_count: usize) -> (std::time::Duration, f64) {
    let db = Emdb::open_in_memory();

    for i in 0..row_count {
        db.insert(format!("bench_{}", i), format!("user_{}", i))
            .unwrap();
    }

    let start = Instant::now();
    for i in 0..row_count {
        let _ = db.get(format!("bench_{}", i)).unwrap();
    }
    let duration = start.elapsed();
    let rate = row_count as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_insert_binary(row_count: usize) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();

    db.create_table(&EntityDef {
        table_name: "bench".into(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: true,
                zone_map: false,
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
        ],
        ..Default::default()
    })
    .unwrap();

    let start = Instant::now();
    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
        ];
        db.insert_binary("bench", i as i64, &values).unwrap();
    }
    let duration = start.elapsed();
    let rate = row_count as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_get(row_count: usize) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();

    db.create_table(&EntityDef {
        table_name: "bench".into(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: true,
                zone_map: false,
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
        ],
        ..Default::default()
    })
    .unwrap();

    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
        ];
        db.insert_binary("bench", i as i64, &values).unwrap();
    }

    let start = Instant::now();
    for i in 0..row_count {
        let _ = db.get("bench", i as i64).unwrap();
    }
    let duration = start.elapsed();
    let rate = row_count as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_scan(row_count: usize) -> std::time::Duration {
    let db = BitcaskBackend::open_memory().unwrap();

    db.create_table(&EntityDef {
        table_name: "bench".into(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: true,
                zone_map: false,
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
        ],
        ..Default::default()
    })
    .unwrap();

    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
        ];
        db.insert_binary("bench", i as i64, &values).unwrap();
    }

    let start = Instant::now();
    let _ = db.scan("bench").unwrap();
    start.elapsed()
}

fn bench_pks_db_hot_query(row_count: usize, query_count: usize) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();

    db.create_table(&EntityDef {
        table_name: "bench".into(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: true,
                zone_map: false,
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
        ],
        ..Default::default()
    })
    .unwrap();

    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
        ];
        db.insert_binary("bench", i as i64, &values).unwrap();
    }

    let hot_keys = [100, 200, 300, 400, 500];
    let start = Instant::now();
    for i in 0..query_count {
        let key = hot_keys[(i % 5) as usize];
        let _ = db.get("bench", key as i64).unwrap();
    }
    let duration = start.elapsed();
    let rate = query_count as f64 / duration.as_secs_f64();
    (duration, rate)
}

#[test]
fn test_comparative_benchmark() {
    let row_count = 100_000;

    println!(
        "\n=== PKS-DB vs emdb 性能对比测试 ({:>6} 条数据) ===",
        row_count
    );
    println!("");

    println!("【1/5】写入性能测试...");
    let (emdb_write_time, emdb_write_rate) = bench_emdb_insert(row_count);
    let (pks_write_time, pks_write_rate) = bench_pks_db_insert_binary(row_count);

    println!("【2/5】读取性能测试...");
    let (emdb_read_time, emdb_read_rate) = bench_emdb_get(row_count);
    let (pks_read_time, pks_read_rate) = bench_pks_db_get(row_count);

    println!("【3/5】全表扫描测试...");
    let pks_scan_time = bench_pks_db_scan(row_count);

    println!("【4/5】热点查询测试...");
    let (pks_hot_time, pks_hot_rate) = bench_pks_db_hot_query(row_count, 200_000);

    println!("");
    println!("╔════════════════════════════════════════════════════════════════╗");
    println!("║              PKS-DB vs emdb 性能对比报告                     ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!(
        "║  测试数据量: {:>6} 条                                      ║",
        row_count
    );
    println!("╚════════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════════╗");
    println!("║                    写入性能对比                               ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!("║  数据库      耗时        吞吐量          PKS-DB 对比           ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!(
        "║  emdb        {:<10}  {:>12.0} 条/秒    -                     ║",
        format!("{:.2?}", emdb_write_time),
        emdb_write_rate
    );
    println!(
        "║  PKS-DB      {:<10}  {:>12.0} 条/秒    × {:.2}              ║",
        format!("{:.2?}", pks_write_time),
        pks_write_rate,
        pks_write_rate / emdb_write_rate
    );
    println!("╚════════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════════╗");
    println!("║                    读取性能对比                               ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!("║  数据库      耗时        吞吐量          PKS-DB 对比           ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!(
        "║  emdb        {:<10}  {:>12.0} 条/秒    -                     ║",
        format!("{:.2?}", emdb_read_time),
        emdb_read_rate
    );
    println!(
        "║  PKS-DB      {:<10}  {:>12.0} 条/秒    × {:.2}              ║",
        format!("{:.2?}", pks_read_time),
        pks_read_rate,
        pks_read_rate / emdb_read_rate
    );
    println!("╚════════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════════╗");
    println!("║                    全表扫描性能                               ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!(
        "║  PKS-DB 全表扫描 ({:>6} 条): {:<10}                        ║",
        row_count,
        format!("{:.2?}", pks_scan_time)
    );
    println!("╚════════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════════╗");
    println!("║                    热点查询性能                               ║");
    println!("╠════════════════════════════════════════════════════════════════╣");
    println!(
        "║  查询次数: {:>6} 次 (5个热点key循环)                        ║",
        200_000
    );
    println!(
        "║  PKS-DB 耗时: {:<10}  吞吐量: {:>12.0} 条/秒              ║",
        format!("{:.2?}", pks_hot_time),
        pks_hot_rate
    );
    println!("╚════════════════════════════════════════════════════════════════╝");
}
