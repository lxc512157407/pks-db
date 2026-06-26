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
        "\n=== PKS-DB vs emdb 鎬ц兘瀵规瘮娴嬭瘯 ({:>6} 鏉℃暟鎹? ===",
        row_count
    );
    println!("");

    println!("銆?/5銆戝啓鍏ユ€ц兘娴嬭瘯...");
    let (emdb_write_time, emdb_write_rate) = bench_emdb_insert(row_count);
    let (pks_write_time, pks_write_rate) = bench_pks_db_insert_binary(row_count);

    println!("銆?/5銆戣鍙栨€ц兘娴嬭瘯...");
    let (emdb_read_time, emdb_read_rate) = bench_emdb_get(row_count);
    let (pks_read_time, pks_read_rate) = bench_pks_db_get(row_count);

    println!("銆?/5銆戝叏琛ㄦ壂鎻忔祴璇?..");
    let pks_scan_time = bench_pks_db_scan(row_count);

    println!("銆?/5銆戠儹鐐规煡璇㈡祴璇?..");
    let (pks_hot_time, pks_hot_rate) = bench_pks_db_hot_query(row_count, 200_000);

    println!("");
    println!("鈺斺晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晽");
    println!("鈺?             PKS-DB vs emdb 鎬ц兘瀵规瘮鎶ュ憡                     鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!(
        "鈺? 娴嬭瘯鏁版嵁閲? {:>6} 鏉?                                     鈺?,
        row_count
    );
    println!("鈺氣晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暆");
    println!("");
    println!("鈺斺晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晽");
    println!("鈺?                   鍐欏叆鎬ц兘瀵规瘮                               鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!("鈺? 鏁版嵁搴?     鑰楁椂        鍚炲悙閲?         PKS-DB 瀵规瘮           鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!(
        "鈺? emdb        {:<10}  {:>12.0} 鏉?绉?   -                     鈺?,
        format!("{:.2?}", emdb_write_time),
        emdb_write_rate
    );
    println!(
        "鈺? PKS-DB      {:<10}  {:>12.0} 鏉?绉?   脳 {:.2}              鈺?,
        format!("{:.2?}", pks_write_time),
        pks_write_rate,
        pks_write_rate / emdb_write_rate
    );
    println!("鈺氣晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暆");
    println!("");
    println!("鈺斺晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晽");
    println!("鈺?                   璇诲彇鎬ц兘瀵规瘮                               鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!("鈺? 鏁版嵁搴?     鑰楁椂        鍚炲悙閲?         PKS-DB 瀵规瘮           鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!(
        "鈺? emdb        {:<10}  {:>12.0} 鏉?绉?   -                     鈺?,
        format!("{:.2?}", emdb_read_time),
        emdb_read_rate
    );
    println!(
        "鈺? PKS-DB      {:<10}  {:>12.0} 鏉?绉?   脳 {:.2}              鈺?,
        format!("{:.2?}", pks_read_time),
        pks_read_rate,
        pks_read_rate / emdb_read_rate
    );
    println!("鈺氣晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暆");
    println!("");
    println!("鈺斺晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晽");
    println!("鈺?                   鍏ㄨ〃鎵弿鎬ц兘                               鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!(
        "鈺? PKS-DB 鍏ㄨ〃鎵弿 ({:>6} 鏉?: {:<10}                        鈺?,
        row_count,
        format!("{:.2?}", pks_scan_time)
    );
    println!("鈺氣晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暆");
    println!("");
    println!("鈺斺晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晽");
    println!("鈺?                   鐑偣鏌ヨ鎬ц兘                               鈺?);
    println!("鈺犫晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暎");
    println!(
        "鈺? 鏌ヨ娆℃暟: {:>6} 娆?(5涓儹鐐筴ey寰幆)                        鈺?,
        200_000
    );
    println!(
        "鈺? PKS-DB 鑰楁椂: {:<10}  鍚炲悙閲? {:>12.0} 鏉?绉?             鈺?,
        format!("{:.2?}", pks_hot_time),
        pks_hot_rate
    );
    println!("鈺氣晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨暆");
}
